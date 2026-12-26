# CANFlow Rust 工作区

English: this directory is the **start** of a GPUI desktop rewrite. It does not replace CANFlow 3.1.4. The Python application, Windows EXE workflow, version, and site stay as they are.

当前发布产品仍是 Python **3.1.4**（`main` 上的 tag `v3.1.4`）。这里只增加一个 Cargo 工作区，不移动、不改写 `canflow/`。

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

`cargo run -p canflow-app` 打开两个独立分析窗口。没有文件时使用合成轨迹。打开真实记录：

```bash
cargo run -p canflow-app -- --blf 记录.blf --dbc 0:数据库.dbc
cargo run -p canflow-app -- --project 工程.canflow.json --blf 记录.blf
cargo run -p canflow-app -- --help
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
- `crates/canflow-app`：GPUI Kit 分析窗口。工具栏按钮来自 Kit；曲线仍自定义绘制（不用 gpui-d3rs，也不改用 Kit 的通用折线图）：
  - 深色底
  - 顶部读数：色块、信号名、播放头处的当前值
  - 青色阶梯线和半透明填充、淡竖网格、底部时间
  - 曲线在空档处断开，空档画斜纹
  - 样本合成桶时可选最小–最大带
  - 下方导航条标出当前可见窗口
  - 播放头表示正在查看的时刻。回放、暂停、停止、点击或方向键跳转都作用在这条时间轴上
  - 测量间隔吸附到当前视野里最近的采样点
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

## 下一步

- 解码进行中按当前视野优先补画，并允许在单个大容器内部取消
- 信号列表超过十几个时的搜索和滚动
- Windows 可执行文件打包；EXE 不内置 BLF/DBC
- 与 Python 3.1.4 的黄金对照

不做的事：实时总线录制、Python 绑定、把 Argus 源码引进来。
