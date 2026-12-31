//! CF_HDROP carries double-NUL-terminated paths. The private format carries
//! only a 128-bit offer ID. Neither reader borrows memory past ReleaseStgMedium.
use super::{Payload, com::Data, pipe::Offer};
use crate::win::memory::{Global, with_lock};
use std::{
    ffi::OsString,
    io,
    os::windows::ffi::{OsStrExt, OsStringExt},
    path::PathBuf,
    ptr::null_mut,
    sync::OnceLock,
};
use windows_sys::{
    Win32::{
        Foundation::*,
        System::{Com::*, DataExchange::RegisterClipboardFormatW, Memory::GlobalSize, Ole::*},
        UI::Shell::{DROPFILES, DragQueryFileW},
    },
    core::HRESULT,
};

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Format {
    Files,
    Peer,
}

impl Format {
    fn id(self) -> u16 {
        match self {
            Self::Files => CF_HDROP,
            Self::Peer => {
                static FORMAT: OnceLock<u16> = OnceLock::new();
                *FORMAT.get_or_init(|| unsafe {
                    RegisterClipboardFormatW(windows_sys::w!("SftPier.Transfer.v1")) as u16
                })
            }
        }
    }

    pub(super) fn descriptor(self) -> FORMATETC {
        FORMATETC {
            cfFormat: self.id(),
            ptd: null_mut(),
            dwAspect: DVASPECT_CONTENT,
            lindex: -1,
            tymed: TYMED_HGLOBAL as u32,
        }
    }

    pub(super) unsafe fn requested(format: *const FORMATETC) -> Result<Self, HRESULT> {
        let requested = format.as_ref().ok_or(E_POINTER)?;
        let kind = match requested.cfFormat {
            CF_HDROP => Self::Files,
            id if id != 0 && id == Self::Peer.id() => Self::Peer,
            _ => return Err(DV_E_FORMATETC),
        };
        if requested.dwAspect != DVASPECT_CONTENT {
            return Err(DV_E_DVASPECT);
        }
        if requested.lindex != -1 {
            return Err(DV_E_LINDEX);
        }
        if requested.tymed & TYMED_HGLOBAL as u32 == 0 {
            return Err(DV_E_TYMED);
        }
        Ok(kind)
    }

    // Prefer the private offer. Querying must never trigger a download.
    pub(super) unsafe fn offered(data: *mut Data) -> Option<Self> {
        let table = &*data.as_ref()?.vtable;
        [Self::Peer, Self::Files].into_iter().find(|kind| {
            let descriptor = kind.descriptor();
            descriptor.cfFormat != 0 && (table.query_get)(data, &descriptor) == S_OK
        })
    }

    pub(super) unsafe fn receive(self, data: *mut Data) -> io::Result<Option<Payload>> {
        let mut raw = STGMEDIUM::default();
        let hr = ((*(*data).vtable).get)(data, &self.descriptor(), &mut raw);
        if hr != S_OK {
            return Ok(None);
        }
        let medium = Received(raw);
        if medium.0.tymed != TYMED_HGLOBAL as u32 {
            return Ok(None);
        }
        let handle = medium.0.u.hGlobal;
        if handle.is_null() {
            return Ok(None);
        }
        Ok(match self {
            Self::Peer => Some(Payload::Peer(Offer::accept(read_id(handle)?)?)),
            Self::Files => {
                let paths = read_files(handle);
                (!paths.is_empty()).then_some(Payload::Paths(paths))
            }
        })
    }
}

struct Received(STGMEDIUM);
impl Drop for Received {
    fn drop(&mut self) {
        unsafe {
            ReleaseStgMedium(&mut self.0);
        }
    }
}

pub(super) fn publish(out: &mut STGMEDIUM, block: Global) {
    out.tymed = TYMED_HGLOBAL as u32;
    out.u.hGlobal = block.into_raw();
    out.pUnkForRelease = null_mut();
}

pub(super) fn encode_id(id: u128) -> Option<Global> {
    Global::new(size_of::<u128>(), |ptr| unsafe {
        ptr.cast::<u128>().write_unaligned(id)
    })
}

unsafe fn read_id(handle: HGLOBAL) -> io::Result<u128> {
    if GlobalSize(handle) < size_of::<u128>() {
        return Err(io::Error::other("无效的拖放标识。"));
    }
    with_lock(handle, |ptr| ptr.cast::<u128>().read_unaligned())
        .ok_or_else(io::Error::last_os_error)
}

pub(super) fn encode_files(files: &[PathBuf]) -> Option<Global> {
    let mut names = Vec::new();
    for path in files {
        let name: Vec<_> = path.as_os_str().encode_wide().collect();
        // The shell accepts regular UNC and drive paths, not verbatim prefixes.
        if let Some(unc) = name.strip_prefix(&[92, 92, 63, 92, 85, 78, 67, 92]) {
            names.extend_from_slice(&[92, 92]);
            names.extend_from_slice(unc);
        } else {
            names.extend_from_slice(name.strip_prefix(&[92, 92, 63, 92]).unwrap_or(&name));
        }
        names.push(0);
    }
    names.push(0);
    let offset = size_of::<DROPFILES>();
    Global::new(offset + size_of_val(names.as_slice()), |ptr| unsafe {
        // GHND zeroes the remaining DROPFILES fields.
        let header = &mut *ptr.cast::<DROPFILES>();
        header.pFiles = offset as u32;
        header.fWide = 1;
        std::ptr::copy_nonoverlapping(names.as_ptr(), ptr.add(offset).cast(), names.len());
    })
}

unsafe fn read_files(handle: HGLOBAL) -> Vec<PathBuf> {
    (0..DragQueryFileW(handle, u32::MAX, null_mut(), 0))
        .filter_map(|i| {
            let n = DragQueryFileW(handle, i, null_mut(), 0).checked_add(1)?;
            let mut path = vec![0; n as usize];
            let actual = DragQueryFileW(handle, i, path.as_mut_ptr(), n);
            (actual > 0 && actual < n)
                .then(|| PathBuf::from(OsString::from_wide(&path[..actual as usize])))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shell_paths_round_trip_unicode_and_verbatim_prefixes() {
        let mut medium = Received(STGMEDIUM::default());
        let paths = [
            r"\\?\UNC\server\共享\文件.txt",
            r"\\?\C:\文档\📂",
            r"D:\普通",
        ]
        .map(PathBuf::from);
        publish(&mut medium.0, encode_files(&paths).unwrap());
        let actual = unsafe { read_files(medium.0.u.hGlobal) };
        assert_eq!(
            actual,
            [r"\\server\共享\文件.txt", r"C:\文档\📂", r"D:\普通"].map(PathBuf::from)
        );
    }

    #[test]
    fn peer_ids_round_trip_and_short_blocks_are_rejected() {
        let id = 0x1234_5678_9abc_def0_fedc_ba98_7654_3210;
        for (block, expected) in [(encode_id(id), Some(id)), (Global::new(1, |_| {}), None)] {
            let mut medium = Received(STGMEDIUM::default());
            publish(&mut medium.0, block.unwrap());
            assert_eq!(unsafe { read_id(medium.0.u.hGlobal) }.ok(), expected);
        }
    }

    #[test]
    fn reject_invalid_formats_before_accessing_storage() {
        let mut request = Format::Files.descriptor();
        assert_eq!(unsafe { Format::requested(&request) }, Ok(Format::Files));
        request.tymed = TYMED_FILE as u32;
        assert_eq!(unsafe { Format::requested(&request) }, Err(DV_E_TYMED));
        request.lindex = 0;
        assert_eq!(unsafe { Format::requested(&request) }, Err(DV_E_LINDEX));
        request.dwAspect = DVASPECT_ICON;
        assert_eq!(unsafe { Format::requested(&request) }, Err(DV_E_DVASPECT));
        request.cfFormat = 0;
        assert_eq!(unsafe { Format::requested(&request) }, Err(DV_E_FORMATETC));
    }
}
