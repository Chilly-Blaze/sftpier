# 轻栈 · SftPier

轻栈是 Windows 11 x64 原生 SSH/SFTP 客户端。单个可执行文件使用 Win32、DWM 和 Common Controls v6，SSH 与压缩库静态链接。

## 构建与运行

在项目目录打开 PowerShell 7，使用已安装的稳定版 x64 MSVC Rust、Visual Studio C++ 构建工具和 Windows SDK。

```powershell
pwsh -NoProfile -File scripts/cargo.ps1 build --release --locked
.\target\release\sftpier.exe
```

应用在 `sftpier.exe` 同目录的 `SftPier-data` 保存档案和编辑缓存。DPAPI 加密的密码可由原 Windows 用户在原系统上解密。首次连接自动保存主机密钥指纹。指纹变化时连接中止。

## 操作

- 新建连接并保存密码。双击档案直连，或选中后按 Enter。远程页可双击目录，也可在路径栏输入路径后按 Enter。
- 用工具栏或右键菜单新建文件、重命名和原地复制。选中项目按 F2 可重命名。副本会使用 `_copy` 和数字后缀。
- 从资源管理器拖入文件或文件夹可上传到当前目录或指针所在的目录。选中远程项目后，可点“下载所选”，也可拖出文件列表，再在 Windows 目录选择器中指定目的地。下载会保留目录层级、时间戳和文件只读属性。
- 双击普通文本、文档或图像文件可用默认应用打开。保存产生内容变化时回传，关闭后清理本地工作副本。回传使用服务器的 `posix-rename@openssh.com` 扩展原子替换文件。远端已变更或服务器不支持原子替换时，可用“保留副本”结束监视并查看本地路径。部分复用进程的编辑器需要在关闭文件后点“结束编辑”。

## 验收与回滚

`scripts/cargo.ps1` 将 Cargo 缓存、构建输出和临时目录限制在项目中。基本测试可用 `pwsh -NoProfile -File scripts/cargo.ps1 test --locked` 运行。回环验收使用 `scripts/sftp-fixture.py`，需要项目内单独准备的 Python 和 Paramiko。测试服务只监听 `127.0.0.1`。

```powershell
# 使用另一个终端运行，fixture 目录必须位于项目内
.\.work\python\python.exe -B scripts/sftp-fixture.py .work/fixture
```

```powershell
$env:SFTPIER_FIXTURE_PORT = Get-Content .work/fixture/port
pwsh -NoProfile -File scripts/cargo.ps1 test --locked -- --include-ignored
pwsh -NoProfile -File scripts/capture.ps1 -Stage check
pwsh -NoProfile -File scripts/capture.ps1 -Stage check -View remote -FixturePort $env:SFTPIER_FIXTURE_PORT
```

截图和可见控件坐标位于 `.verify`。阶段标签 `stage-1` 到 `stage-7` 可重现各里程碑。需要回滚单个阶段时，可在当前分支用 `git revert <commit>` 保留历史。
