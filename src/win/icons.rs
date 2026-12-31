//! One small, DPI-sized image list per window. Stock icons never require
//! shell lookups on remote paths, even when a directory has thousands of rows.
use super::scale;
use windows_sys::Win32::{
    Foundation::HWND,
    UI::{Controls::*, Shell::*, WindowsAndMessaging::*},
};

#[derive(Clone, Copy)]
pub enum Icon {
    Folder,
    OpenFolder,
    File,
    Link,
    Server,
}

pub unsafe fn load_icons(list: HWND) {
    let icons = [
        (Icon::Folder, SIID_FOLDER),
        (Icon::OpenFolder, SIID_FOLDEROPEN),
        (Icon::File, SIID_DOCNOASSOC),
        (Icon::Link, SIID_LINK),
        (Icon::Server, SIID_SERVER),
    ];
    let size = scale(list, 16);
    let images = ImageList_Create(size, size, ILC_COLOR32 | ILC_MASK, icons.len() as i32, 0);
    if images == 0 {
        return;
    }
    ImageList_SetImageCount(images, icons.len() as u32);
    let flags = if size <= 16 {
        SHGSI_SMALLICON
    } else {
        SHGSI_LARGEICON
    };
    for (index, stock) in icons {
        let mut info = SHSTOCKICONINFO {
            cbSize: size_of::<SHSTOCKICONINFO>() as u32,
            ..Default::default()
        };
        if SHGetStockIconInfo(stock, SHGSI_ICON | flags, &mut info) >= 0 {
            ImageList_ReplaceIcon(images, index as i32, info.hIcon);
            DestroyIcon(info.hIcon);
        }
    }
    // The list view owns its current images. A DPI change detaches the old set.
    let old = SendMessageW(list, LVM_SETIMAGELIST, LVSIL_SMALL as usize, images);
    if old != 0 {
        ImageList_Destroy(old);
    }
}
