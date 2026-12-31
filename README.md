<p align="center">
  <img src="./assets/sftpier.svg" width="88" height="88" alt="轻栈图标，粉色落日下的栈桥">
</p>

<h1 align="center">轻栈 · SftPier</h1>

<p align="center">
  <strong>像整理本地文件一样，管理远程服务器。</strong><br>
  Windows x64 原生 SSH / SFTP 客户端，双击一个 EXE 即可运行。
</p>

https://github.com/user-attachments/assets/f2167c6b-04ba-4d65-83e4-b7e1999de2a4

<p align="center">
  <a href="https://github.com/Chilly-Blaze/sftpier/releases">发布版本</a> &nbsp;·&nbsp;
  <a href="#quick-start">第一次连接</a> &nbsp;·&nbsp;
  <a href="#files">管理文件</a> &nbsp;·&nbsp;
  <a href="#transfer">跨主机复制</a> &nbsp;·&nbsp;
  <a href="#edit">编辑与回传</a> &nbsp;·&nbsp;
  <a href="#faq">常见问题</a>
</p>

片中，一封名为 `sunset.txt` 的信从西岸送到了东岸。用轻栈，你也可以把整个项目目录从一台服务器拖到另一台。要改配置文件，双击就能用熟悉的本地编辑器打开，保存后轻栈会把改动传回去。

<a name="quick-start"></a>

## 第一次连接

在 Windows 10（1607 及以上）或 Windows 11 的 x64 电脑上运行 `sftpier.exe`。轻栈免安装，使用精简标准库打包并压缩后约 **380 KiB**。开始前，请确认服务器已开启 SFTP，并允许使用 SSH 密码或密钥登录。

1. 打开轻栈，点 **＋ 新建连接**。给连接起个容易辨认的名称，例如“西岸”。
2. 选择**远程主机**的系统，填入主机名或 IP、端口（默认 `22`）、用户名。选择 **密码** 或 **私钥文件** 登录。私钥文件留空时，轻栈先尝试 SSH 代理，再尝试输入框提示的默认路径。默认在 `%USERPROFILE%\.ssh` 目录下依次查找 `id_rsa`、`id_ed25519`、`id_ecdsa`，选取首个存在的文件。也可点 **浏览…** 指定 OpenSSH 格式的 RSA、Ed25519、ECDSA 私钥或 RSA PEM 私钥（PKCS#1、PKCS#8）。带口令的 OpenSSH 私钥需要先加载到 SSH 代理。
3. 如需经过跳板机，展开 **高级设置**，勾选 **SSH 跳板**，按从本机到目标机的顺序逐台 **添加**。每跳可独立填写账号、端口和密码或选择密钥。选中跳板后可编辑、移除或调整顺序。目标机只填在主表单中。跳板机需允许 SSH TCP 转发，下一跳的主机名由上一跳解析。收起高级设置不会停用跳板。取消勾选并保存会删除此连接的跳板配置。
4. 填写连接后要打开的**远程路径**。可先点 **连通测试** 检查 SSH 登录和 SFTP 目录访问权限。测试会核对已有指纹，不记录新指纹。测试失败可点 **详情** 查看原因，仍能点 **保存**。双击已保存的连接即可登录。

| 主机系统 | 用户名 | 远程路径示例 |
| --- | --- | --- |
| Linux | 默认填入 `root`，请换成实际登录账户 | 默认 `/`，也可以填 `/home/studio` |
| Windows | 填写服务器上的 SSH 用户名 | 默认 `/C:/`，其他盘符可填 `/D:/projects` |

### 整理连接

- 右键列表空白处选 **新建分组**。分组显示在未分组连接上方，双击分组或按 <kbd>Enter</kbd> 可收起或展开。右键分组可以在组内新建连接、重命名分组或解散分组。解散后保留所有连接。
- 按住连接约 0.3 秒再拖动。拖到另一条连接的上半行或下半行，按粉色插入线调整位置。拖到分组上会加入该组，拖到空白处会移到未分组列表末尾。可用 <kbd>Ctrl</kbd> 或 <kbd>Shift</kbd> 多选后一起拖动，按 <kbd>Esc</kbd> 取消。
- 列头排序只影响当前视图。手动拖放后会退出列头排序，并保存新的顺序和分组。按 <kbd>Ctrl</kbd> + <kbd>F</kbd> 可按连接名、分组、主机或用户名查找。搜索会临时展开匹配的分组。

<a name="files"></a>

## 管理文件

双击文件夹进入下一级，或在路径栏输入路径后按 <kbd>Enter</kbd>。窗口底部每 5 秒刷新一次 CPU、内存、磁盘占用和开机时长。

| 想做什么 | 怎么操作 |
| --- | --- |
| 排序 | 点 **名称**、**大小** 或 **修改时间**，依次切换升序、降序和默认顺序。默认文件夹在前，同类按名称排列。连接页的列标题也能这样排序。 |
| 复制路径 | 右键文件或文件夹可 **复制绝对路径** 或 **复制文件名**。多选时按显示顺序复制，每项占一行。 |
| 找文件 | 按 <kbd>Ctrl</kbd> + <kbd>F</kbd>，输入文件名的一部分。<kbd>Enter</kbd> 选中第一个结果，<kbd>Esc</kbd> 关闭筛选。只查当前目录。 |
| 上传 | 从资源管理器拖入文件或文件夹。松开在文件夹上就上传到该文件夹，松开在空白处就上传到当前目录。同名文件可选 **重命名**、**覆盖远端** 或 **取消**。同名目录只能改名或取消。 |
| 下载 | 把选中的项目拖到资源管理器，或右键选 **下载所选**，再指定保存位置。 |
| 新建或整理 | 右键空白处可 **新建文件夹** 或 **新建文件**。列表两侧和底部始终留有空白。右键文件可 **重命名** 或 **原地复制**，副本名会加上 `_copy`。 |

覆盖上传时，轻栈先写入临时文件，再检查原文件是否改变。确认后远端版本发生变化，或服务器不支持原子替换时，轻栈会停止覆盖。批量上传会逐个替换，已完成的替换不会自动撤销。

> **删除文件夹会同时删除其中的所有内容。** 确认前请核对当前连接、路径和选中的项目。

### 远程终端

连接成功后，点右上角的 **终端**。窗口默认向右扩展约一半，点终端标题栏的图标可以切到下方或切回右侧。拖动分隔条调整大小。窗口最大化或屏幕空间不足时，两块区域会适应可用空间。

在终端里按住 <kbd>Ctrl</kbd> 滚动鼠标滚轮，或按 <kbd>Ctrl</kbd> 加 <kbd>+</kbd> 或 <kbd>−</kbd> 调整字号。点 **−** 隐藏终端，再次打开可以继续原来的会话。每个窗口只保留一个终端，远程 Shell 异常退出时会自动重启。文件管理连接断开或点 **返回连接** 时，会话结束。

在终端中按 <kbd>Ctrl</kbd> + <kbd>F</kbd> 搜索已保留的输出。按 <kbd>Enter</kbd> 查看下一处，按 <kbd>Shift</kbd> + <kbd>Enter</kbd> 查看上一处，按 <kbd>Esc</kbd> 关闭搜索。

终端最多保留 100,000 行滚动历史。点击终端标题栏的双页图标，可将保留的历史和当前屏幕内容复制为纯文本。拖选文字后单击右键复制选区，未选中文字时单击右键粘贴。

点 **剪刀** 清除当前可见首行上方的历史，保留首行及其下方的全部内容。点 **环形箭头** 会结束当前终端会话，清空输出并在同一台服务器上启动新的 Shell。

终端使用当前档案独立连接同一台服务器，需要服务器允许分配伪终端（PTY）并启动交互式 Shell。

<a name="transfer"></a>

## 跨主机复制

以片中的“西岸”和“东岸”为例，两台主机各开一个窗口。

1. 在第一个窗口连接“西岸”。再次运行同一个 `sftpier.exe`，在第二个窗口连接“东岸”。
2. 在“西岸”选中 `sunset.txt`，拖到“东岸”的文件列表。也可以同时选中文件和文件夹。
3. 在目标文件夹上松开，或在空白处松开以复制到当前目录。进度显示在路径栏上方，任一窗口都可以取消。

**源文件会保留。** 如果目标位置已有同名项目，整批复制会停止。请先处理重名项目，或换一个目标目录再拖放。

<details>
<summary><strong>两台主机不能互相登录，也能复制吗？</strong></summary>

可以。轻栈优先尝试主机间直传，先由目标主机拉取，再尝试由源主机推送。发起端需要能运行 OpenSSH 的 `sftp`，能访问对端并且已有公钥登录权限。

直传不可用时，轻栈会复用两个窗口的 SSH 连接，通过本机内存中转。两台主机只需允许你的电脑分别登录。中转速度取决于本机的上下行带宽，完成提示会显示实际路线。

</details>

<details>
<summary><strong>传很多小文件时，如何减少等待？</strong></summary>

直接拖放整个目录即可。上传或下载时，单个所选目录连同子目录包含至少 32 个普通文件，轻栈会优先尝试用 `tar` 打包传输。跨主机中转时，按这次拖放的普通文件总数计算。

如果服务器限制远程命令、缺少 `tar` 或归档格式不兼容，轻栈会自动切回逐文件 SFTP 传输。

打包通道连续两分钟无 I/O 进展时会结束当前尝试。右键可取消或强制结束传输，也可以确认关闭传输窗口。在窗口中可右键查看最近一次回退或失败的详情。若连接中断、远端进程退出状态未确认或清理超时，详情会显示可能残留的暂存路径。

</details>

<a name="edit"></a>

## 编辑与回传

双击常见文档、文本和图片时，轻栈会用 Windows 默认应用打开。对未识别的文件，确认提示后可以通过 Windows **打开方式** 自选编辑器。请只打开可信文件，并保存到原工作副本。看到 **正在监视保存** 后就可以编辑。保存时如果内容有变化，轻栈会自动回传。看到 **已回传** 后再关闭文件，轻栈会清理本地工作副本。

如果编辑期间有人改了远程文件，轻栈会暂停回传并提示冲突。想保留双方的改动时，选 **另存为**。

| 选择 | 结果 |
| --- | --- |
| **另存为** | 保留远程原件，把你的修改保存为另一个远程文件，之后继续监视新文件。 |
| **保留本地** | 保留本机副本，停止自动回传，远程文件保持原样。 |
| **覆盖远端** | 用你的修改替换远程版本。请先确认对方的更改可以舍弃。 |

<a name="faq"></a>

## 常见问题

<details>
<summary><strong>为什么无法连接，或提示主机密钥已变更？</strong></summary>

先核对地址、端口和登录账户。密码变更后，选中档案点 **编辑**，输入新密码并保存。密码模式下编辑时留空会保留原密码。点 **显示** 可核对输入内容，输入框为空时可查看已保存的密码。点 **隐藏** 恢复遮挡。切换为密钥模式并保存会移除原密码，轻栈只记录私钥路径。

轻栈首次连接会记录主机密钥指纹。使用跳板时会按连接路径逐跳校验指纹。以后指纹不匹配时会中止连接，请先向服务器管理员核实变更原因。连接空闲时，轻栈每 30 秒发送一次保活消息。文件操作和回传前如发现掉线，会尝试重新连接并核对指纹。传输中断后，请检查目标文件再重试。

</details>

<details>
<summary><strong>多个窗口可以同时使用同一个连接吗？</strong></summary>

可以。再次启动轻栈，选择同一个连接即可。各窗口可以独立浏览目录和打开终端。多个窗口编辑同一文件时，先保存的版本会回传。其他窗口会保留本地副本，并在检测到版本变化时提示冲突，可选择另存为或确认覆盖。

同一台电脑、同一 Windows 用户下的新版轻栈会协调文件操作。传输、重命名或删除涉及正在使用的文件或目录时，请按提示稍后重试。编辑回传会自动等待并重新核对版本。终端命令、其他客户端和其他电脑不受本机锁约束。

</details>

<details>
<summary><strong>回传失败，或关闭文件后仍在监视怎么办？</strong></summary>

回传失败时，右键选择 **保留编辑副本**，避免丢失本地修改。轻栈回传需要服务器支持 `posix-rename@openssh.com` 扩展，以便原子替换文件。

部分编辑器会让多个文件共用一个进程。若关闭文件后轻栈仍在监视，请确认已经保存并关闭该文件，再在轻栈的右键菜单中选择 **结束编辑**。

</details>

<details>
<summary><strong>能浏览文件，为什么看不到主机监控？</strong></summary>

检查连接档案里选择的主机系统。轻栈使用独立的 SSH 连接读取监控数据。Linux 读取 `/proc` 和根分区，Windows 通过 PowerShell 和 CIM 查询系统盘等信息。服务器限制远程命令时，仍可使用 SFTP 管理文件。

</details>

<details>
<summary><strong>连接存在哪里？怎么备份或从旧版升级？</strong></summary>

在资源管理器地址栏输入 `%LOCALAPPDATA%\SftPier-data`。同一 Windows 用户的各个窗口共享这份数据，移动或重命名 EXE 不会改变存储位置。

- **备份**时请同时保存 `connections.json` 和 `known-hosts.json`。保存的密码由 Windows DPAPI 保护，换电脑或用户后需要重新输入。
- **从旧版升级**时先关闭旧版，把新版 EXE 放在原来的 `SftPier-data` 文件夹旁启动一次。确认连接列表后即可移动 EXE。旧版文件会保留，原有编辑副本仍在旧目录的 `edits` 中。
- **没有自动导入**时，检查用户数据目录是否已有 `connections.json`。已有档案优先，包括主动清空的列表。主机指纹冲突也会中止导入。

</details>

## 构建与运行

开发前可先读[架构与扩展指南](./docs/architecture.md)，了解窗口、会话线程和 SFTP 层如何协作完成一次文件操作，以及如何复用现有的表单、锁和传输逻辑。

<details>
<summary><strong>从源码构建和打包</strong></summary>

准备 PowerShell 7、稳定版 Rust（x64 MSVC）、Visual Studio C++ 构建工具和 Windows SDK。在项目根目录执行以下命令。

```powershell
pwsh -NoProfile -File scripts/cargo.ps1 build --release --locked
.\target\release\sftpier.exe
```

运行 `pwsh -NoProfile -File scripts/package.ps1` 可同时生成原生版和压缩版 `target\dist\sftpier.exe`。首次打包会把固定版本的 UPX 下载到 `.work` 并校验 SHA-256。脚本会检查原生版是否包含验收参数、测试标记或本机项目路径，再检查压缩完整性并输出成品大小。

需要分析包体积时，运行 `pwsh -NoProfile -File scripts/package.ps1 -SizeReport`。脚本会额外生成 `.verify/size-report.md` 和 `.verify/size-symbols.csv`，列出两版文件大小、SHA-256、PE 分区及原生代码的符号占用估算。报告仅依赖 Python 标准库。普通打包无需 Python。

默认打包使用稳定版 Rust 和 `panic=abort`。需要更小的单文件时，加上 `-Compact`。此模式用固定版本的 nightly 从源码重编标准库，选择按体积优化的算法。遇到程序内部 panic 时直接终止，不再格式化 panic 信息和堆栈。连接失败、文件冲突等常规错误依然显示。两个模式使用相同的成品路径，后一次打包会替换前一次的输出。

在已安装 rustup 的 PowerShell 会话中执行以下命令。环境变量只作用于当前会话，nightly 工具链和源码都保存在项目内。首次准备需要联网，后续可跳过安装命令。

```powershell
$env:RUSTUP_HOME = Join-Path $PWD '.work/rustup'
$env:CARGO_HOME = Join-Path $PWD '.cargo-home'
$env:TEMP = Join-Path $PWD '.work/tmp'
$env:TMP = $env:TEMP
[void][IO.Directory]::CreateDirectory($env:TEMP)
rustup toolchain install nightly-2026-12-31-x86_64-pc-windows-msvc --profile minimal --component rust-src --no-self-update
pwsh -NoProfile -File scripts/package.ps1 -Compact
```

两种打包模式都会在 `.work/package` 下为 ssh2 0.9.7 生成兼容副本，使非 UTF-8 文件名可以正常跳过。发布版静态链接 SSH 库，省去应用从未启用的 SSH 传输层压缩代码。远程 tar 打包传输独立运行。登录签名使用依赖库提供的精简版 Ed25519 和 SHA-512 实现，文件校验保留 SHA-256 硬件加速。

打包后运行 `pwsh -NoProfile -File scripts/smoke.ps1` 可验证两种成品均能启动、创建连接列表并正常退出。此检查只读当前配置，发现程序旁有可能触发迁移的旧数据目录时会停止。

轻栈使用 Win32、DWM 和 Common Controls v6。桌面验收在 Windows 11 上完成。替换图标时请将 [SVG 源图](./assets/sftpier.svg) 导出为多尺寸 `assets/sftpier.ico`，关闭正在运行的发布版后重新打包。

</details>

<details>
<summary><strong>测试与窗口截图</strong></summary>

`scripts/cargo.ps1` 将依赖缓存、构建输出与临时目录限制在项目内。运行基本测试用 `pwsh -NoProfile -File scripts/cargo.ps1 test --locked`。

回环测试使用项目内的 Python 和 Paramiko。脚本默认从 `.work\python\Scripts\python.exe` 启动解释器，也可用 `-Python` 指定项目内的其他解释器。准备好依赖后，在项目根目录运行以下命令。

```powershell
pwsh -NoProfile -File scripts/test.ps1
pwsh -NoProfile -File scripts/cargo.ps1 build --locked --features verify-ui
pwsh -NoProfile -File scripts/verify-ui.ps1 -Stage check
```

- `test.ps1` 运行体积报告工具测试和 Rust 离线回归。回环服务分别模拟正常传输、打包成功、失败回退、慢速接收、超时和取消。
- `verify-ui.ps1` 用本机回环服务检查连接、登录、文件操作、编辑回传、监控和终端。它会模拟慢登录，用文件句柄模拟外部编辑器，并把窗口截图与控件树保存到 `.verify`。两套脚本会自动关闭回环服务，成功时清理本次运行的临时目录。
- 只复查一个场景可用 `pwsh -NoProfile -File scripts/verify-ui.ps1 -Stage check -Views probe-jump`。可选场景见 [capture.ps1](./scripts/capture.ps1) 的 `View` 列表。所有截图均要求 `verify-ui` 构建，脚本启动前会拒绝误传的正式包。

需要逐步调试时，可在单独终端手动启动一个仅监听 `127.0.0.1` 的服务。

```powershell
.\.work\python\Scripts\python.exe -B scripts/sftp-fixture.py .work/fixture-manual --jump --terminal --monitor
```

在另一个终端指定端口与测试密钥，使用上面构建的验收版单独截图。调试结束后在服务终端按 <kbd>Ctrl</kbd> + <kbd>C</kbd> 退出。

```powershell
$env:SFTPIER_FIXTURE_PORT = Get-Content .work/fixture-manual/port
$env:SFTPIER_FIXTURE_KEY = "$PWD\.work\fixture-manual\fixture.pem"
pwsh -NoProfile -File scripts/capture.ps1 -Stage check -View password
pwsh -NoProfile -File scripts/capture.ps1 -Stage check -View remote -FixturePort $env:SFTPIER_FIXTURE_PORT
```

把 `remote` 换成 `probe-key` 可验证指定私钥，`probe-jump` 检查两跳登录，`shared` 同时打开两个窗口，`upload` 和 `unknown` 分别检查重名上传和未知文件提示。手动调试编辑时，可给 `-View edit` 加上 `-IsolatedEditor -VerifyEdit`，验证回传内容和工作副本清理。启动测试服务时可加 `--tar ok` 或 `--tar fail`，分别模拟归档成功和中途失败。

</details>
