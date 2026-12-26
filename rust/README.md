# CANFlow GPUI 工作区

English: this directory is the GPUI desktop app. The formal Windows release is `canflow-rs-windows-x86_64.zip` (`canflow-rs.exe`). A `v*` tag must match the `canflow-app` version. The previous Python product release remains [v3.1.4](https://github.com/lingPoint/CANFlow/releases/tag/v3.1.4).

当前正式发布是 GPUI 桌面版 **3.2.0**。版本写在 `crates/canflow-app/Cargo.toml`，Windows 版本资源由该版本生成。`v*` 标签必须等于这个版本。这里不移动、不改写 `canflow/`。上一版 Python 产品发布仍是 **3.1.4**（tag `v3.1.4`）。

许可与仓库其余部分相同：[PolyForm Noncommercial 1.0.0](../LICENSE.md)。仅限非商业用途。

## 构建

需要 Rust stable（1.100 或更新；`rust-toolchain.toml` 指向 stable）。GPUI Kit 1.1.0 的依赖图用到 `str::trim_prefix`，因此 1.85 不够。在 Linux 上检查 GPUI 需要 Wayland、X11、Vulkan 和 fontconfig 的开发包；`cargo test --workspace` 还要能链接 `libxkbcommon-x11`。

```bash
cd rust
cargo test -p canflow-core
cargo check --workspace
cargo run -p canflow-app
```

`cargo test` 覆盖核心库：BLF 读写、容器时间索引、DBC 解码、SQLite 样本库、多文件回放计划和阶梯曲线几何。界面 crate 在没有显示器的环境里用 `cargo check` 即可；曲线几何不依赖窗口。

分析窗口依赖 [GPUI Kit 1.1.0](https://crates.io/crates/gpui-kit)。它锁定官方 GPUI 0.3.0，并带上 `gpui-component` 与默认图标。应用只声明 `gpui-kit`，通过 `gpui_kit::*` 使用 GPUI。

Windows 正式包不是上面的 `cargo run`，也不是仓库根目录的 Python `CANFlow.exe`。见 [Windows 包](#windows-包)。

`cargo run -p canflow-app` 打开两个独立分析窗口。没有文件时窗口停在导入 BLF，不画合成轨迹。打开真实记录：

```bash
cargo run -p canflow-app -- --blf 记录.blf --dbc 0:数据库.dbc
cargo run -p canflow-app -- --project 工程.canflow.json --blf 记录.blf
cargo run -p canflow-app -- --help
cargo run -p canflow-app -- --version
```

窗口里「配置 DBC」打开通道映射（指定 DBC、新增通道、删除映射、最近 DBC、报文匹配率），「添加信号」打开可搜索的勾选列表，信号组的替换、追加、保存、删除、导入和导出都在这个对话框里。指定文件时仍走系统选择器；没有图形界面时用上面的命令行。

## 本里程碑已经做了什么

- `crates/canflow-core`：对外类型是 CANFlow 自己的，第三方 crate 包在内部。
  - **BLF**：用 [autors-blf 0.1.1](https://crates.io/crates/autors-blf) 解码 CAN / CAN FD。通道号改成与 python-can 相同的从 0 开始。文件头 `SYSTEMTIME` 按 UTC 加到对象时间上，和 Python 3.1.4 一致。远程帧不进入样本。
  - **容器时间索引**：扫描顶层 `LOG_CONTAINER`，记下文件偏移和该容器里的时间范围。按时间读时只解压相交的容器，不生成合并 BLF。对象跨容器被截断时索引标成不可靠，调用方改走顺序读取。这和 Python 里「索引只是优先提示，顺序回放才是准的」同一条规则。
  - **DBC**：用 [dbc-parse 0.1.2](https://crates.io/crates/dbc-parse) 解析 Intel / Motorola 和基本多路复用。短报文里放不下的信号不输出（不把缺的字节当成 0）。空指纹或缺失指纹视为匹配；信号已不在 DBC 里则标为未解析，项目文件仍保留它。
  - **SQLite**：`rusqlite`（bundled）+ WAL + `synchronous=NORMAL`。表结构沿用 3.1.4：`samples`、`overview_config`、两级 `overview`。游标用原始样本，宽视野用 min/max 桶。
  - **回放计划**：按首帧时间排序，拒绝时间重叠，保留文件之间的空隙，不写合并文件。传输状态有播放、暂停、停止、跳转，以及「新选信号优先补当前视野」的 backfill 描述。
  - **工程与信号组**：读写 schema_version 1 的 `.canflow.json` / `.canflow-signals.json`。未知字段原样保留。版本不是 1 就报错，不静默丢字段。
  - **窗口集合**：默认打开两个独立分析窗口；Ctrl+W 不能关掉最后一个。Ctrl+Shift+N 再开一个，Ctrl+Tab 在平台返回的窗口列表上切换。
  - **解码线程**：选定信号在后台写入 SQLite。可在容器和样本批次之间停止。单个超大容器的解压还不能从中间打断。
- `crates/canflow-app`：GPUI Kit 分析窗口。两行顶栏、左侧信号列表、分轨道曲线和底栏都用 Kit：
  - `TitleBar` 放窗口和项目操作，下一行 `Toolbar` 放导入、配置 DBC、添加信号、回放和显示设置
  - 浅色和深色用 Kit 的 Default Light / Default Dark，选择记在本机
  - 「配置 DBC」打开通道表对话框，按通道指定 DBC；工具栏不再另放通道选择
  - 左侧信号列表用 Checkbox 控制轨道是否显示
  - 每条可见轨道一条 `LineChart.step_after`，空档切开后留空
  - 最小–最大打开时再叠一层不接收指针的低值和高值折线
  - 轨道外层处理拖动和滚轮，改时间窗后再把点交给图表
  - 下方全程走势用不可交互的 `LineChart`，可见范围用范围 Slider
  - 播放头表示正在查看的时刻。回放、暂停、停止、点击或方向键跳转都作用在这条时间轴上
  - 测量间隔吸附到当前视野里最近的采样点
  - 底部 `StatusBar` 显示当前步骤、游标读数和解码进度
  - 项目和信号组按 schema_version 1 打开和保存，未知字段、未解析信号和空指纹匹配都保留
  - 这是离线回放，不是 Argus 那种跟到「现在」的系统监控，也没有进程表

阶梯是 CAN 信号的画法。实时页那种单调三次贝塞尔曲线不用于这里。

界面只参考了 Argus 历史曲线的公开说明（阶梯、空档、最小最大、导航条、读数标签）。没有复制 Argus 或 GPUI Kit 的源码。窗口通过 crates.io 上的 `gpui-kit` 使用 Kit 组件。

## 和 Python 3.1.4 对齐、以后怎么做黄金对照

仓库里通常没有客户 BLF/DBC。本里程碑的测试文件由 `write_log_file` 生成，或由 DBC 文本直接解析。

指纹字符串按 Python `json.dumps(..., ensure_ascii=False, sort_keys=True, separators=(",", ":"))` 再做 SHA-256，字段与 `canflow.core.signal_definition_fingerprint` 相同：`frame_id`、`extended`、`name`、`start`、`length`、`byte_order`（`little_endian` / `big_endian`）、`is_signed`、`scale`、`offset`、`minimum`、`maximum`、`unit`、`choices`。单元测试锁了两条与 CPython 3.12 一致的摘要。`dbc-parse` 把缺失单位收成空字符串；cantools 有时是 `null`。对照真实 DBC 时要把这两种空单位看成同一件事，或在黄金样本里单独记一笔。

有真实样本之后：

1. 用 **Python 3.1.4**（不要用别的版本）把选定信号导出为 `python-samples.csv`，表头 `storage_key,timestamp,value`。`storage_key` 形如 `0:256:0:EngineSpeed`。
2. 用本核心解出同一批样本，写成 `rust-samples.csv`，列相同。
3. 两个文件放进一个目录，设置 `CANFLOW_GOLDEN_DIR` 后运行：

   ```bash
   cargo test -p canflow-core -- --ignored golden_csv_against_python_314
   ```

   时间差应小于 1e-6 秒，物理值差应小于 1e-4。不要把客户 BLF/DBC 提交进仓库，也不要打进以后的 EXE。

定义指纹可以用同一套 JSON 再比一次 SHA-256。`definition_payload` 就是那条 JSON。

## Windows 包

English: this is the Windows zip of the GPUI app, `canflow-rs.exe` inside `canflow-rs-windows-x86_64.zip`. A matching `v*` tag publishes that zip as the latest release. The Python workflow [`.github/workflows/build-windows-exe.yml`](../.github/workflows/build-windows-exe.yml) builds `CANFlow.exe` as a workflow artifact only and publishes no GitHub release. The existing [v3.1.4](https://github.com/lingPoint/CANFlow/releases/tag/v3.1.4) Python release is unchanged.

在 Windows 上打包（Linux 上不能编出这个 EXE；GPUI 的 release 构建要用 Windows SDK 里的 `fxc.exe` 把 HLSL 编进程序，并用 MSVC 链接）。需要：

- Rust stable，以及目标 `x86_64-pc-windows-msvc`（脚本会执行 `rustup target add`）
- Visual Studio Build Tools 的「使用 C++ 的桌面开发」，包含 MSVC 和 Windows 10/11 SDK。SDK 提供 `fxc.exe`（着色器）和 `rc.exe`（图标与版本信息）

在仓库根目录：

```powershell
./scripts/build_rust_windows.ps1
```

产物是 `rust/dist/canflow-rs-windows-x86_64.zip`。里面是 `canflow-rs.exe`、`LICENSE.md`（PolyForm Noncommercial 1.0.0）和 `README.txt`。没有 BLF、DBC，也没有 Python 版的 `CANFlow.exe`。脚本核对可执行文件的版本资源是否等于 `canflow-app` 的版本，并运行 `--help` 与 `--version`。脚本用 `-C target-feature=+crt-static` 静态链接 C 运行库；如果链接结果仍依赖 VC++ 运行库 DLL，脚本会从本机的 VC 可再发行目录把那些 DLL 放进同一个目录。Direct3D 11 用系统自带的 DLL，不另外附带。

若本机 SDK 版本不是 GPUI 写死的 `10.0.26100.0`，脚本会选用已安装 SDK 里最新的 x64 `fxc.exe`，并设置 `GPUI_FXC_PATH`。也可以自己先设置这个环境变量。

本地 `cargo run -p canflow-app` 的程序名仍是 `canflow`。打进 zip 时改名为 `canflow-rs.exe`，避免和 Python 版的 `CANFlow.exe` 弄混。Release 构建是 Windows GUI 子系统：双击不会弹出控制台；在已有控制台里运行 `canflow-rs.exe --help` 或 `--version` 仍会打印用法或版本。

CI 分成两条，都跑在 `windows-latest` 上，和 Python 的 `Build Windows EXE` 分开：

- 预览包是 [`.github/workflows/build-rust-windows.yml`](../.github/workflows/build-rust-windows.yml)。改动 `rust/`、上述脚本或这个 workflow 的 pull request，以及推到 `main` 的同类提交，会编译并上传工件 `canflow-rs-windows-x86_64-<完整 SHA>`。Pull request 只上传工件，不创建 GitHub Release。
- 推到 `main`，或在 Actions 里手动运行 **Build Rust Windows package**（`workflow_dispatch`），还会发布预发布版本。标签是 `canflow-rs-<完整 SHA>`，标题是 `CANFlow GPUI preview <短 SHA>`，标记为 prerelease，并且 `--latest=false`。这些预发布可以随后用匹配的 `v*` 标签做成正式 GPUI 发布。
- 正式发布是 [`.github/workflows/release-gpui-windows.yml`](../.github/workflows/release-gpui-windows.yml)。推送 `v*` 标签时，标签必须等于 `canflow-app` 的版本（当前 `v3.2.0`），然后把同一份 `canflow-rs-windows-x86_64.zip` 发布为 latest。发布说明是 `docs/releases/<版本>.md`。
- Python 的 `Build Windows EXE` 只编译并上传工件 `CANFlow.exe`，不创建任何 GitHub Release，包括 `build-<SHA>` 预发布。已有的 [v3.1.4](https://github.com/lingPoint/CANFlow/releases/tag/v3.1.4) 保持不动。

手动触发预览：打开仓库的 Actions → **Build Rust Windows package** → Run workflow，选中要构建的分支。跑完后，该次运行的 Artifacts 里有 zip；除 pull request 事件外，同一提交还会出现在 Releases 的预发布列表中。

## 下一步

- 解码进行中按当前视野优先补画，并允许在单个大容器内部取消
- 信号列表超过十几个时的搜索和滚动
- 与 Python 3.1.4 的黄金对照

不做的事：实时总线录制、Python 绑定、把 Argus 源码引进来。
