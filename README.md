# 轻栈 · SftPier

轻栈是 Windows x64 原生 SSH/SFTP 客户端。单个可执行文件使用 Win32、DWM 和 Common Controls v6，SSH 与压缩库静态链接。Windows 11 提供粉白标题栏和系统圆角。Windows 10 1607 及以上具备所用基础 API，较旧的 DWM 会沿用系统边框。本项目的桌面验收在 Windows 11 上完成。

## 构建与运行

在项目目录打开 PowerShell 7，使用已安装的稳定版 x64 MSVC Rust、Visual Studio C++ 构建工具和 Windows SDK。

```powershell
pwsh -NoProfile -File scripts/cargo.ps1 build --release --locked
.\target\release\sftpier.exe
```

应用在 `sftpier.exe` 同目录的 `SftPier-data` 保存档案和编辑缓存。DPAPI 加密的密码可由原 Windows 用户在原系统上解密。首次连接自动保存主机密钥指纹。指纹变化时连接中止。

## 操作

- 新建连接时选择主机系统。Linux 默认使用 `root` 和 `/`。Windows 请输入实际 SSH 用户名，远程路径默认为 `/C:/`，可改为其他盘符。保存密码后可双击档案直连。远程页可双击目录，或在路径栏输入路径后按 Enter。
- 在远程列表空白处右键可新建文件或选取文件上传。右键项目可打开、重命名、原地复制、下载和删除。删除需要确认，删除目录时会递归删除其中的内容。副本使用 `_copy` 和数字后缀。
- 从资源管理器拖入文件或文件夹可上传到当前目录或指针所在的目录。选中的远程文件和文件夹可以一起拖到资源管理器的目标目录，由 Windows 执行复制和处理同名冲突。拖放暂存使用应用数据目录，普通“下载所选”可从菜单打开目录选择器。下载保留目录层级、时间戳和文件只读属性。
- 用右键菜单或双击打开普通文本、文档或图像文件。保存产生内容变化时回传，关闭后清理本地工作副本。回传使用服务器的 `posix-rename@openssh.com` 扩展原子替换文件。回传失败时，可从右键菜单选择“保留编辑副本”。部分复用进程的编辑器需要在关闭文件后使用右键菜单里的“结束编辑”。
- 远程页底部每 5 秒刷新 CPU、内存、磁盘占用和开机时长。Linux 读取 `/proc` 和根分区，Windows 使用 PowerShell/CIM 查询主机与系统盘。请选择连接档案对应的主机系统。采样通过独立的 SSH 连接执行只读查询，服务器限制远程命令时，文件操作照常可用。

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

启动测试服务时追加 `--monitor` 可生成两种平台的监控样例。在轻栈里将远程路径设为 `/`，切换主机系统可查看不同回包。

截图和可见控件坐标位于 `.verify`。阶段标签 `stage-1` 到 `stage-7` 可重现各里程碑。需要回滚单个阶段时，可在当前分支用 `git revert <commit>` 保留历史。
