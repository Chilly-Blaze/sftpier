# 轻栈架构与扩展指南

轻栈是一个 Windows x64 单文件应用。一个进程对应一个主窗口，窗口之间通过本机文件锁、命名管道和共享配置协作。读代码可以先跟踪一次重命名。

1. [窗口命令](../src/ui/actions.rs)把菜单和快捷键归到同一操作。表单收集名称，窗口通过 `Request::Mutate` 发送 `Mutation::Rename`。
2. [前台请求](../src/ui/events.rs)在发送成功后占用一个任务位置。[会话线程](../src/worker/session.rs)检查连接，再由[远端变更模块](../src/remote/mutation.rs)校验名称并同时锁定源和目标。
3. SFTP 调用成功后，会话线程重新读取目录并返回 `Completion::Changed`。界面更新列表和选中行。若改名成功但刷新失败，错误信息会保留已完成的操作，调用方不会重放改名。

## 代码放在哪里

下表列出主要职责。与目录同名的 `.rs` 文件是模块入口，子目录存放内部实现。优先从入口使用类型和操作，让实现细节保留在子模块。

| 模块 | 负责的决策 | 相关实现 |
| --- | --- | --- |
| [ui](../src/ui.rs) | 主窗口持有哪些视图、当前能做什么、消息如何转换为请求 | [分发](../src/ui/window.rs) · [控件](../src/ui/controls.rs) · [列表](../src/ui/rows.rs) · [传输状态](../src/ui/transfer_status.rs) |
| [dialog](../src/dialog.rs) | 表单的草稿、校验、确认与取消 | [模态循环](../src/dialog/runtime.rs) · [布局](../src/dialog/layout.rs) · [连接](../src/dialog/connection.rs) · [名称与冲突](../src/dialog/names.rs) |
| [worker](../src/worker.rs) | 什么操作需要串行执行，哪条消息结束当前任务 | [会话](../src/worker/session.rs) · [传输事件适配](../src/worker/transfer.rs) |
| [remote](../src/remote.rs) | 如何连接、验证主机、操作远程路径、发布文件 | [会话](../src/remote/session.rs) · [认证](../src/remote/auth.rs) · [遍历](../src/remote/walk.rs) · [发布](../src/remote/publication.rs) |
| [transfer](../src/transfer.rs) | 传哪些文件、采用哪条路线、何时允许回退 | [计划](../src/transfer/plan.rs) · [执行](../src/transfer/copy.rs) · [归档](../src/transfer/archive.rs) · [跨窗口](../src/transfer/peer.rs) |
| [editor](../src/editor.rs) | 工作副本何时稳定、当前允许发布哪个版本 | [系统打开方式](../src/editor/shell.rs) · [文件监视](../src/editor/watch.rs) · [回传](../src/editor/publish.rs) |
| [config](../src/config.rs) | 存储格式、兼容性、凭据与主机信任策略 | [档案](../src/config/profile.rs) · [存储](../src/config/store.rs) · [迁移](../src/config/migration.rs) · [主机指纹](../src/config/hosts.rs) |
| [monitor](../src/monitor.rs) | 采样间隔、重连和计数基线 | [远端采集](../src/monitor/probe.rs) · [样本解析](../src/monitor/sample.rs) · [界面格式化](../src/ui/metrics.rs) |
| [terminal](../src/terminal.rs) | 交互式 Shell、历史、输入、视口与停靠 | [PTY](../src/terminal/shell.rs) · [历史](../src/terminal/history.rs) · [绘制](../src/terminal/paint.rs) · [停靠](../src/terminal/dock.rs) |
| [drop_target](../src/drop_target.rs) | OLE 协商、介质所有权和拖放目标身份 | [COM](../src/drop_target/com.rs) · [数据格式](../src/drop_target/medium.rs) · [本机管道](../src/drop_target/pipe.rs) |
| [win](../src/win.rs) | Win32 资源和通用控件的访问规则 | [窗口状态](../src/win/state.rs) · [绘图](../src/win/graphics.rs) · [内存](../src/win/memory.rs) |

```mermaid
flowchart LR
    drag[drop_target] -->|路径或管道| ui
    ui -->|前台请求| worker
    worker -->|完成与通知| ui
    ui --> dialog
    ui --> terminal
    worker --> editor
    worker --> transfer
    worker --> monitor
    worker --> remote
    editor --> remote
    transfer --> remote
    monitor -->|独立会话| remote
    terminal -->|独立会话| remote
    dialog -->|连通测试| remote
    remote --> config
```

图中只画主要调用路径。窗口侧使用 `win`。配置和恢复记录共享 [storage](../src/storage.rs) 的原子 JSON 写入。文件名检查集中在 [filename](../src/filename.rs)，缓冲复制、摘要和本地暂存清理集中在 [file_io](../src/file_io.rs)。`remote` 不引用窗口、工作线程消息或具体传输路线。耗时操作通过回调报告进度和请求决策，底层无需知道提示框怎么画。

## 线程和资源的边界

### 窗口重入

主窗口和终端子窗口在 `GWLP_USERDATA` 中各持有一份状态。每次 `win::state::route` 分发消息时再保留一份 `Rc<RefCell<T>>`。嵌套消息可能同步销毁窗口，`WM_NCDESTROY` 先清空槽位，最外层分发返回后状态才能最终析构。保留状态引用不会延长 `HWND` 的有效期。

需要同步重绘、切换焦点或执行拖放时，先结束会妨碍重入的可变借用。嵌套回调通过 `try_borrow_mut` 处理忙碌状态。模态表单使用自己的栈上 `Modal`，由 `show` 保证窗口在它返回前销毁。嵌套绘制只访问独立的字体、画刷和控件信息。

### 连接分组与列表顺序

两个列表共用 [Rows](../src/ui/rows.rs) 和[三态排序](../src/ui/sort.rs)。可见行分别映射到 `Row::Item` 或 `Row::Group`，即使编号相同也不会混用。排序只改变显示顺序，选择、右键和重命名仍按原始索引定位。连接页在[渲染时](../src/ui/profiles/view.rs)按分组组织连接，搜索期间独立记录折叠状态。

[连接拖动](../src/ui/profiles/reorder.rs)记录按下时的连接索引，按显示顺序保存多选项。落点对应目标行之前、之后，或某个分组的末尾。取消或失去鼠标捕获时直接丢弃拖动状态。松开后由[分组存储](../src/config/store/groups.rs)在配置锁内核对快照并执行一次移动。远程文件的 OLE 拖放使用单独的事件流。

配置文件中的 `groups` 数组保存一级分组，允许空组。`profiles` 数组定义手动顺序，可选的 `group` 字段记录分组名。旧版无分组的档案直接显示在根列表。改名和解散同步更新所有成员，解散只清除归属。

### 会话事件

每个文件窗口有一个 `Worker`。线程独占主连接和至多一个活动编辑副本。`Activity` 区分空闲、普通请求和带取消句柄的传输，保证同一窗口只有一个前台请求。

| 事件 | 处理方式 |
| --- | --- |
| `Completed(Completion)` | 结束初始连接或一次前台请求。成功、失败和取消都有明确结果。 |
| `Edit(Update)`、`Remote(Notice)` | 更新编辑、连接或删除状态，保留正在进行的前台任务。 |
| `Progress`、`UploadConflict` | 更新进度或用一次性回复通道返回选择。等到最终完成事件再释放任务位置。 |
| 事件通道断开 | 结束当前会话并处理尚未完成的拖放。 |

`FinishEdit`、`KeepEdit`、`ResolveEdit` 只改变编辑生命周期。可参考[上传冲突测试](../src/worker/tests.rs)，它验证了冲突选择、取消完成和后续浏览的顺序。

监控和终端分别建立独立连接，避免大文件传输占用交互通道。监控丢弃失效会话时一起丢弃 CPU 基线。终端线程收发字节、网格尺寸和会话状态，输出队列有界。隐藏终端保留会话，断开时释放连接。实时解码器保留跨数据包的 UTF-8 和控制序列状态。历史回放与搜索用独立视口，[字形分组](../src/terminal/paint/runs.rs)负责宽字符、组合字符和选择优先级，GDI 只绘制结果。

### 表单与认证

- `Page` 定义布局、创建、命令、定时器和清理。通用运行时管理焦点、模态循环和退出。用 `Panel` 按逻辑坐标创建控件，由布局层统一换算 DPI。
- 主机和跳板共享 [Fields](../src/dialog/endpoint.rs) 与 [认证行](../src/dialog/auth.rs)，校验后生成 `Endpoint`。保存和[连通测试](../src/dialog/probe.rs)使用同一份已校验草稿。输入改变即丢弃旧接收端，过期结果无法覆盖新状态。探测失败仍可保存。
- 首次正常连接使用 `HostPolicy::Remember`。监控、终端和重连使用 `RequireKnown`。连通测试用 `Probe`，不写新指纹。全部策略逐跳核对已有记录，指纹改变时停止连接。
- [私钥格式识别](../src/remote/key/format.rs)、[libssh2 回调](../src/remote/key.rs)和 [CNG 句柄](../src/remote/key/cng.rs)各自处理格式、协议和资源释放。密码保护集中在 [DPAPI 适配](../src/config/secret.rs)。

## 多窗口写入与故障处理

### 配置与文件使用两种不同的锁

[配置锁](../src/config.rs) `instance.lock` 对配置的读、改、写过程加锁。新增未分组档案可以合并到最新列表。组内新增、编辑、删除和拖放都要核对用户选中时的快照，防止另一窗口移动或删除行后写错档案。迁移时先锁定目标，旧目录已有锁文件时再获取共享锁。保留额外字段，遇到未知格式版本或指纹冲突时停止。写入先在同目录生成临时 JSON，再发布。

[操作锁](../src/remote/locks.rs) `operations.lock` 使用 Windows 字节区间锁。远端路径以已认证的主机密钥指纹区分命名空间，Windows 路径统一盘符表示和大小写。本地路径先解析父目录。批量请求按区间排序、去重，重复区间取更强的锁。

- 读取单文件可持共享锁，修改和递归操作独占目标树。祖先目录加共享锁，允许同级文件并行，阻止另一个窗口重命名或删除祖先目录。
- 通过文件句柄持有锁。若部分区间申请失败，关闭句柄自动释放已申请的区间。交互操作遇到冲突提示重试，编辑回传等待下一轮轮询。
- 这些锁只协调共享数据目录的本机轻栈实例。其他电脑、终端和其他客户端仍能修改文件。内容复核能发现检查时已经发生的变化，不能消除外部写入发生在最后一次检查与重命名之间的竞争。

### 覆盖需要再次核对

[上传](../src/transfer/upload.rs)和[编辑回传](../src/editor/publish.rs)共享版本类型与原子发布操作。用修改时间、长度和 SHA-256 识别普通文件，区分已删除和其他类型的目标。这样即使文件长度和时间戳相同，内容变化也能触发冲突。

1. 在提示覆盖之前记录所见的远端版本。等待用户选择期间释放快照锁，覆盖授权只适用于这个版本。
2. 申请操作锁，在目标旁独占创建 `.sftpier-*.pending` 文件，写入并关闭。编辑回传还会检查实际上传的内容摘要是否与本地快照相同。
3. 发布前复查目标版本。另存为时用禁止覆盖的重命名，替换现有文件要求服务器支持 `posix-rename@openssh.com`。服务器不支持时停止替换，不能先删除原件再写入。
4. 覆盖逐个文件生效。完成的替换从回滚记录中移除，后续失败会报告已完成数量。批量操作没有跨文件的原子提交保证。

### 传输和拖放

`Plan` 把源、目标、冲突决策和整批操作锁组织到一起。遍历先处理父目录，恢复目录属性和回滚时倒序执行。`file_io::copy` 在读前检查取消，成功写完一块后才累计进度或更新摘要。[Reporter](../src/transfer/progress.rs)管理可见的阶段和错误详情。

- 普通上传和下载由 [Journal](../src/transfer/cleanup.rs) 记录本次独占创建的项目。归档上传和跨窗口接收先通过 `RemoteStage::create` 锁定并创建专用目录，最后显式选择 `finish`、`rollback` 或 `abandon`。远端进程可能仍在写入，析构时只释放资源。
- [Stop](../src/remote/control.rs) 只在传输期间绑定套接字。普通取消允许限时清理，强制停止会中断当前连接。远端进程退出状态未确认时保留暂存路径并报告，防止清理和写入同时发生。
- 跨窗口拖放使用一次性管道。双方都检查进程 ID 和可执行文件路径。源端持有源树锁，目标端负责[选择路线和发布](../src/transfer/peer/receive.rs)。按拉取、推送、归档中转、逐文件中转的顺序尝试。只有在发布前、停止写入并完成必要清理后才允许回退。归档成员必须匹配[传输清单](../src/transfer/archive/ustar.rs)。
- 拖给资源管理器使用 `CF_HDROP`。读取数据时才下载到[私有目录](../src/drop_target/staging.rs)，最后一次 `Release` 释放数据对象及暂存内容。跨窗口传输的私有格式仅携带管道标识。

## 新功能如何落地

### 扩展文件操作

1. 在[命令编号](../src/ui/ids.rs)、[菜单](../src/ui/menu.rs)和 [actions](../src/ui/actions.rs) 加入口。菜单和快捷键走同一条命令。通过 [Rows](../src/ui/rows.rs) 将筛选、排序后的行号还原成模型索引。
2. 文件和文件夹共用 `Mutation::Create`。名称表单负责输入，变更层用 `require_leaf` 校验单个文件名，在目标树锁内检查重名并执行独占创建。
3. 沿用 `Request::Mutate`、`Completion::Changed` 及刷新逻辑。参考[回环测试](../src/remote/tests.rs)覆盖同名、非法名称和祖先锁冲突，用[长目录验收](../scripts/verify/folder.ps1)检查右键留白和新建后的选中行。

### 给目标机和跳板增加一个连接参数

1. 如果每跳可以不同，字段属于 `Endpoint`。如果只描述最终工作目录或界面行为，字段属于 `Profile`。提供旧档案默认值，测试未知字段往返和多窗口同时编辑的场景。
2. 共享字段在 `Fields` 或认证行中增加，单独的高级选项放在 `Connection`。变更会影响连接结果时，使已有探测结果失效。验证保存和探测取得相同的值。
3. 在 [auth](../src/remote/auth.rs) 的逐跳入口使用连接参数，让探测、主会话、监控和终端继承相同规则。覆盖直连、多跳、错误输入、重连与旧配置迁移。

### 增加监控指标

在 `monitor/probe.rs` 定义平台采集方式，在 `monitor/sample.rs` 解析字段、单位和边界，最后由 `ui/metrics.rs` 决定如何显示。新指标不可用时仍应保留有效字段。用模拟输出测试缺失、溢出和重连，复用现有调度线程。

## 提交前检查

参考 [Linux 内核编码规范](https://docs.kernel.org/process/coding-style.html) 中关于函数、清理和注释的原则。每个函数应有清楚的任务，错误路径尽早返回。让所有权体现释放顺序，用注释解释重入、协议兼容和回滚前提。格式交给 `rustfmt`。可穷举的操作用枚举，共享行为用函数或小型 trait。例如表单共用 `Page`，远端变更用 `Mutation`。有不同生命周期的对象可以共用底层操作，分别管理自己的状态。

在项目根目录执行以下检查。完整回归和截图需要项目内 Python 环境及 Paramiko，缓存和临时目录约定见 [README](../README.md#构建与运行)。

```powershell
pwsh -NoProfile -File scripts/cargo.ps1 fmt -- --check
pwsh -NoProfile -File scripts/cargo.ps1 clippy --locked -- -D warnings
pwsh -NoProfile -File scripts/cargo.ps1 clippy --locked --tests -- -D warnings
pwsh -NoProfile -File scripts/cargo.ps1 clippy --locked --all-features --tests -- -D warnings
pwsh -NoProfile -File scripts/test.ps1
pwsh -NoProfile -File scripts/cargo.ps1 build --locked --features verify-ui
pwsh -NoProfile -File scripts/verify-ui.ps1 -Stage check
pwsh -NoProfile -File scripts/package.ps1 -SizeReport
pwsh -NoProfile -File scripts/smoke.ps1
```

- 单元测试和回环辅助代码使用 `#[cfg(test)]`。模拟启动、隔离配置和截图场景仅在 `verify-ui` 验收构建启用。截图脚本在启动前检查标记，正式打包反向检查标记和项目路径。界面发生变化时，按 [AGENTS.md](../AGENTS.md) 逐张查看 `.verify` 下的 PNG 和控件树。
- 普通打包可以省略 `-SizeReport`。报告模式使用同次链接的 MSVC 映射与原生 PE，输出 `.verify/size-report.md` 和 `.verify/size-symbols.csv`。先核对两版 SHA-256，再比较磁盘字节数和代码段。符号按相邻起始地址估算，同地址只计一次。内联、泛型、链接器合并和压缩字典都会改变归属。
- 评估新控件或抽象时，使用相同工具链和构建参数做单项对照。保留安全检查、兼容性和原有功能，分别记录原生版与压缩版的变化。仅凭源码行数或单个符号的大小无法推算压缩收益。
