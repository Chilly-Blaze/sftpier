# 轻栈 · SftPier

轻栈是 Windows x64 原生 SSH/SFTP 客户端。单个可执行文件使用 Win32、DWM 和 Common Controls v6，SSH 与压缩库静态链接。Windows 11 提供粉白标题栏和系统圆角。Windows 10 1607 及以上具备所用基础 API，较旧的 DWM 会沿用系统边框。本项目的桌面验收在 Windows 11 上完成。

## 构建与运行

在项目目录打开 PowerShell 7，使用已安装的稳定版 x64 MSVC Rust、Visual Studio C++ 构建工具和 Windows SDK。

```powershell
pwsh -NoProfile -File scripts/cargo.ps1 build --release --locked
.\target\release\sftpier.exe
```

发布构建使用 Windows 10 及以上系统自带的 UCRT，静态链接 VCRuntime。执行 `pwsh -NoProfile -File scripts/package.ps1` 可同时生成原生版和单文件压缩版 `target\dist\sftpier.exe`。首次打包从 UPX 官方 GitHub 发布页下载固定版本到 `.work` 并校验 SHA-256，后续复用本地工具。压缩版启动时在内存中解压。脚本检查压缩完整性和 1,000,000 字节上限后才替换发布文件。

替换图标时，关闭正在运行的发布版，用新的多尺寸 ICO 覆盖 `assets/sftpier.ico`，再运行 `pwsh -NoProfile -File scripts/package.ps1`。Cargo 会自动重新编译图标资源。两个版本的 EXE 文件和窗口都使用这份 ICO。`assets/sftpier.svg` 是设计源文件，修改 SVG 后需导出 ICO。

## 数据目录与升级

轻栈通过 Windows 已知文件夹定位当前用户的 `%LOCALAPPDATA%\SftPier-data`。可将此路径粘贴到资源管理器地址栏。移动、重命名或替换 EXE 后，同一 Windows 用户的各个窗口共享连接档案、主机指纹、编辑工作区和拖放缓存。

首次从旧版升级时，请先关闭旧版，将新版 EXE 放在原来的 `SftPier-data` 文件夹旁启动一次。确认连接列表后即可移动 EXE。若已经移动了 EXE，可将它放回原处完成首次启动。旧版文件保留为备份，旧的编辑副本仍在原目录的 `edits` 下。

- 用户目录尚无 `connections.json` 时，轻栈从当前 EXE 旁导入旧连接和 `known-hosts.json`。主机指纹冲突会中止导入。已保存的用户档案优先，包括主动清空的连接列表。
- `connections.json` 使用 UTF-8 JSON。配置格式版本 `schema_version` 独立于应用版本。当前为 1，兼容旧版无版本号的 `profiles` 数组结构。缺少系统、端口或路径时分别采用 Linux、22 和当前目录 `.`。编辑时保留同一格式下的未知字段。遇到更高版本或损坏的配置会提示错误并保留原文件。
- 备份时请一并保存 `connections.json` 和 `known-hosts.json`。密码密文由 Windows DPAPI 绑定到原系统和原用户。首次连接自动记录主机密钥指纹，指纹变化时连接中止。

## 操作

- 可重复启动同一份轻栈。每个窗口连接一个账户，同一 Windows 会话中主机、端口、用户名相同的连接只能由一个窗口使用。返回连接页或关闭窗口后可在其他窗口重新连接。
- 跨连接复制只通过拖放发起。选中文件、目录或两者的组合，拖到另一轻栈窗口的远程列表，松开在目录行会复制到该目录，松开在空白处会复制到当前目录。目标已有同名项目时整批停止。任一窗口均可取消，完成提示会显示传输路线。
- 轻栈先让目标主机拉取，再尝试从源主机推送。直传需要发起端可执行 OpenSSH `sftp`、能访问对端并已具备公钥登录权限。轻栈用已连接会话的主机公钥校验对端，Windows 发起端会在远端用户主目录临时写入该公钥。
- 两台主机无法互登时，轻栈自动复用两个窗口各自的 SSH 会话，通过本机内存中转。两端只需接受本机登录，密码和私钥留在本机。一次拖放合计至少 32 个普通文件时，轻栈尝试在源端用 `tar` 打包，在本机按清单校验并重建归档流，再由目标端解包到暂存目录。校验通过后才移到目标位置。任一端禁用命令、缺少 `tar` 或格式不兼容时，自动回退到逐文件 SFTP。中转速度受本机上下行带宽限制。

- 新建连接时选择主机系统。Linux 默认使用 `root` 和 `/`。Windows 请输入实际 SSH 用户名，远程路径默认为 `/C:/`，可改为其他盘符。保存密码后可双击档案直连。远程页可双击目录，或在路径栏输入路径后按 Enter。
- 在远程页按 `Ctrl+F` 或右键选择“筛选当前目录”，按文件名实时筛选。`Enter` 选中首个结果，`Esc` 关闭筛选，切换目录时自动清空。连接管理页按 `Ctrl+F` 可定位到档案搜索框。
- 连接空闲时每 30 秒发送 SSH 保活。文件操作和编辑回传前先检查连接，掉线时按原档案重新连接并核对主机密钥。操作过程中断时请核对目标状态后重试。
- 在远程列表空白处右键可新建文件或选取文件上传。右键项目可打开、重命名、原地复制、下载和删除。删除需要确认，删除目录时会递归删除其中的内容。副本使用 `_copy` 和数字后缀。
- 从资源管理器拖入文件或文件夹可上传到当前目录或指针所在的目录。选中的远程文件和文件夹可以一起拖到资源管理器的目标目录，由 Windows 执行复制和处理同名冲突。拖放暂存使用应用数据目录，普通“下载所选”可从菜单打开目录选择器。下载保留目录层级、时间戳和文件只读属性。
- 每个选中的目录递归包含至少 32 个普通文件时，上传和下载会优先通过 SSH 执行远端 `tar` 流式传输。远端禁止执行命令、缺少 `tar` 或打包格式不兼容时，自动切回逐文件 SFTP。传输进度显示在路径栏上方，完成后自动收起。
- 用右键菜单或双击打开普通文本、文档或图像文件。保存产生内容变化时回传，关闭后清理本地工作副本。回传前检查远端修改时间和大小，在替换前复核内容。发生冲突时可选“覆盖远端”“另存为”或“保留本地”。另存后继续监视新文件，保留本地会结束监视。回传使用服务器的 `posix-rename@openssh.com` 扩展原子替换文件。回传失败时，可从右键菜单选择“保留编辑副本”。部分复用进程的编辑器需要在关闭文件后使用右键菜单里的“结束编辑”。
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

测试服务可追加 `--tar ok` 或 `--tar fail` 模拟流式传输成功或中途失败，运行测试前将 `$env:SFTPIER_FIXTURE_TAR` 分别设为 `ok` 或 `fail`。默认关闭 tar 模拟，对应 `off`。

截图和可见控件坐标位于 `.verify`。使用 `git log --oneline` 查看每次变更的提交哈希和说明。需要回滚单笔变更时，可在当前分支用 `git revert <commit>` 保留历史。
