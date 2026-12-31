"""Measure the packaged PE files and estimate linked code by symbol start.

Use scripts/package.ps1 -SizeReport so the MSVC map and PE are from one link.
Only the Python standard library is needed. No project code is imported.
"""
import argparse
from collections import Counter
import csv
from dataclasses import dataclass
from hashlib import sha256
from pathlib import Path
import re
import struct

ROOT = Path(__file__).resolve().parents[1]
OUTPUT = ROOT / ".verify"


@dataclass(frozen=True)
class Section:
    index: int
    size: int
    rva: int
    disk: int


class Image:
    def __init__(self, path):
        self.path = path
        data = path.read_bytes()
        self.size = len(data)
        self.digest = sha256(data).hexdigest()
        if not data.startswith(b"MZ") or len(data) < 64:
            raise ValueError(f"Expected a PE executable in {path}")
        pe, = struct.unpack_from("<I", data, 60)
        if pe + 24 > len(data):
            raise ValueError(f"Truncated PE header in {path}")
        signature, machine, count, self.timestamp = struct.unpack_from("<4sHHI", data, pe)
        if signature != b"PE\0\0" or machine != 0x8664 or not count:
            raise ValueError(f"Expected x64 PE in {path}")
        optional_size, = struct.unpack_from("<H", data, pe + 20)
        table = pe + 24 + optional_size
        header = table + 40 * count
        if optional_size < 32 or header > len(data) or data[pe + 24:pe + 26] != b"\x0b\x02":
            raise ValueError(f"Invalid PE32+ header in {path}")
        self.address, = struct.unpack_from("<Q", data, pe + 24 + 24)
        self.sections = {}
        occupied = [(0, header)]
        for index in range(1, count + 1):
            raw, size, rva, disk, offset = struct.unpack_from("<8s4I", data, table)
            name = raw.rstrip(b"\0").decode("ascii")
            if not name or name in self.sections:
                raise ValueError(f"Invalid section {name} in {path}")
            if disk:
                end = offset + disk
                if end > self.size or any(offset < b and a < end for a, b in occupied):
                    raise ValueError(f"Invalid disk range for {name} in {path}")
                occupied.append((offset, end))
            self.sections[name] = Section(index, size, rva, disk)
            table += 40

    def breakdown(self):
        remainder = self.size - sum(s.disk for s in self.sections.values())
        parts = [f"文件头及区外数据 {remainder / 1024:.1f}"]
        parts.extend(f"{k} {v.disk / 1024:.1f}" for k, v in self.sections.items() if v.disk)
        return "、".join(parts)


# A Rust v0 symbol can contain multiple crate references after inlining.
# Use the first encoded crate and its immediate module as a consistent proxy.
CRATE = re.compile(r"Cs[0-9A-Za-z]+_(\d+)_?")
MODULE = re.compile(r"(\d+)_?")
SYMBOL = re.compile(r"^\s+([\da-f]+):([\da-f]+)\s+(\S+)\s+([\da-f]{16})\s+(?:f\s+)?(.+)$", re.I)
TIMESTAMP = re.compile(r"^\s*Timestamp is ([0-9a-f]+)\b", re.I | re.M)


def origin(symbol, obj):
    """Use only contiguous Rust path components, stopping at backreferences."""
    if "liblibssh2_sys-" in obj:
        return ["libssh2"]
    prefix = CRATE.search(symbol)
    if not prefix:
        return ["sftpier", "main"] if symbol == "main" else ["Windows / CRT"]
    offset = prefix.end() + int(prefix[1])
    path = [symbol[prefix.end():offset]]
    while match := MODULE.match(symbol, offset):
        length = int(match[1])
        if not length or match.end() + length > len(symbol):
            break
        offset = match.end() + length
        path.append(symbol[match.end():offset])
    return path


GROUPS = {
    "Rust 标准库与运行时": "alloc core std std_detect rustc_demangle __rustc",
    "SSH 库与绑定": "libssh2 libssh2_sys ssh2",
    "密钥、摘要与编码": (
        "base64 base64ct cmov const_oid curve25519_dalek der digest ed25519_dalek "
        "pem_rfc7468 sec1 sha2 signature ssh_encoding ssh_key subtle zeroize"
    ),
    "序列化": "itoa serde serde_core serde_json zmij",
    "终端解析与字符宽度": "vt100 vte unicode_width",
}
LIBRARIES = {name: group for group, names in GROUPS.items() for name in names.split()}


def group(crate, module):
    if crate == "sftpier":
        if module in ("worker", "remote", "transfer"):
            return "应用 · 会话与传输"
        if module in ("ui", "dialog", "win"):
            return "应用 · 窗口与表单"
        if module == "terminal":
            return "应用 · 终端"
        return "应用 · 配置、编辑、拖放等"
    if crate == "Windows / CRT":
        return crate
    return LIBRARIES.get(crate, "其他依赖")


def symbols(image, link_map):
    section = image.sections.get(".text")
    if not section or not section.size or section.size > section.disk:
        raise ValueError("Expected a native executable with a .text section")
    stamp = TIMESTAMP.search(link_map)
    if not stamp or int(stamp[1], 16) != image.timestamp:
        raise ValueError("Link map timestamp does not match the executable")
    starts = {}
    for line in link_map.splitlines():
        match = SYMBOL.match(line)
        if not match or int(match[1], 16) != section.index:
            continue
        offset, address = int(match[2], 16), int(match[4], 16)
        if address != image.address + section.rva + offset or offset > section.size:
            raise ValueError("Link map address is outside the executable's code section")
        starts.setdefault(offset, (match[3], match[5]))
    if not starts:
        raise ValueError("No matching code symbols")
    starts.setdefault(0, ("<alignment>", ""))
    offsets = sorted(starts)
    for start, end in zip(offsets, offsets[1:] + [section.size]):
        if start == end:
            continue
        name, obj = starts[start]
        path = origin(name, obj)
        module = path[1] if len(path) > 1 else ""
        category = group(path[0], module)
        yield end - start, hex(start + section.rva), category, path[0], "::".join(path), name


def report(native, packed, rows):
    lines = ["# 轻栈 · Windows x64 构建体积", "",
             "磁盘占用含 PE 对齐，1 KiB = 1024 字节。", "",
             "| 成品 | 字节 | KiB | 文件布局（KiB） |", "| --- | ---: | ---: | --- |"]
    for name, image in (("原生", native), ("压缩", packed)):
        lines.append(f"| {name} | {image.size} | {image.size / 1024:.1f} | {image.breakdown()} |")
    lines += ["", "## 原生代码段估算", "",
              "按相邻链接符号的起始地址估算，同地址只计一次。内联、泛型、对齐和共用函数都会影响归属。"
              "压缩版共享字典，无法按下表计算移除功能能节省的空间。", "",
              "| 分组 | KiB | 代码段占比 |", "| --- | ---: | ---: |"]
    totals = Counter()
    for size, _, category, *_ in rows:
        totals[category] += size
    total = sum(totals.values())
    if total != native.sections[".text"].size:
        raise ValueError("Missing code ranges")
    for name, size in totals.most_common():
        lines.append(f"| {name} | {size / 1024:.1f} | {size / total:.1%} |")
    lines += ["", "## 最大的十段机器码", "", "完整符号保存在 [size-symbols.csv](size-symbols.csv)。", "",
              "| 起始 RVA | 符号路径前缀 | KiB |", "| --- | --- | ---: |"]
    for size, rva, _, _, label, _ in rows[:10]:
        lines.append(f"| {rva} | {label} | {size / 1024:.1f} |")
    lines += ["", "## SHA-256", ""]
    for image in (native, packed):
        lines.append(f"- {image.path.relative_to(ROOT).as_posix()} `{image.digest}`")
    return "\n".join(lines) + "\n"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("link_map", type=Path)
    args = parser.parse_args()
    native = Image(ROOT / "target/release/sftpier.exe")
    packed = Image(ROOT / "target/dist/sftpier.exe")
    link_map = args.link_map.read_text(encoding="ascii", errors="replace")
    rows = sorted(symbols(native, link_map), reverse=True)
    summary = report(native, packed, rows)
    OUTPUT.mkdir(exist_ok=True)
    with (OUTPUT / "size-symbols.csv").open("w", newline="", encoding="utf-8-sig") as file:
        writer = csv.writer(file)
        writer.writerow(["估计字节", "起始 RVA", "分组", "库", "路径前缀", "链接符号"])
        writer.writerows(rows)
    path = OUTPUT / "size-report.md"
    path.write_text(summary, encoding="utf-8")
    print(path)


if __name__ == "__main__":
    try:
        main()
    except (ValueError, OSError) as error:
        raise SystemExit(f"Size report failed: {error}") from error
