![CANFlow Logo](img/canflow-logo.svg)

# CANFlow v3.2.0

CANFlow 是 Windows 桌面 CAN / CAN FD 离线分析工具。多份记录可在独立窗口中对照，多段 BLF 可在同一窗口串联回放；录制工具继续采集时，也可以回看已保存的历史文件。

![CANFlow 多窗口分析](img/workspace-1600.png)


[访问网站](https://canflow.zerox.cc/) · [下载 Windows 版本](https://github.com/lingPoint/CANFlow/releases)


## 工作中的痛点

1. 一次只能分析一个 BLF，难以对比不同记录。
2. 多段文件需要逐个打开，回放分析容易中断。
3. 工程录制期间无法回看历史文件，影响现场问题排查。

## 功能概览

- **多窗口对照**：各窗口独立导入 BLF、配置 DBC、选择信号和控制回放。默认在同一个主窗口里叠放两个分析子窗口，可按需增减。
- **多段串联回放**：同一窗口内按最早采集时间依次回放多个 BLF，保留原始时间和文件间空白；不生成合并文件，时间范围重叠的记录需放在不同窗口。
- **历史记录回看**：录制工具继续采集时，可离线分析已完成录制的文件。CANFlow 不负责实时录制，也不读取正在写入的文件。
- **信号选择复用**：项目保存通道、DBC 映射和信号选择；信号组支持替换、追加、导入和导出，切换项目后可复用。
- **波形与测量**：信号使用独立纵轴，通过游标查看数值，或选择真实采样点测量时间间隔。




## 启动

从 [Releases](https://github.com/lingPoint/CANFlow/releases) 下载 `canflow-rs-windows-x86_64.zip`，解压后运行 `canflow-rs.exe`。版本标签必须等于应用版本（当前为 `v3.2.0`），并发布该 zip 为 latest。推到 `main` 的构建仍是预发布，标签为 `canflow-rs-<提交>`。压缩包不包含 BLF 或 DBC 文件，请自行选择本地记录和配置。窗口操作见 [rust/README.md](rust/README.md)。

也可以在已有控制台里运行：

```powershell
canflow-rs.exe --help
canflow-rs.exe --version
canflow-rs.exe --blf 记录.blf --dbc 0:数据库.dbc
```

本地打包 Windows zip：

```powershell
./scripts/build_rust_windows.ps1
```

产物是 `rust/dist/canflow-rs-windows-x86_64.zip`。

## 使用

1. 默认在主窗口里打开两个分析子窗口。用标题栏“新增窗口”“关闭窗口”管理子窗口；新窗口会出现在主窗口下方。快捷键：Ctrl+Shift+N 新增窗口，Ctrl+W 关闭当前窗口，Ctrl+Tab 切换当前子窗口。点击某个子窗口即可把它设为当前窗口。
2. 点击“导入 BLF”添加记录。“文件管理”可查看已导入文件。没有文件时窗口停在导入 BLF。
3. 点击“配置 DBC”为 CAN 通道指定 DBC，也可新增通道、删除映射或查看最近 DBC。各窗口配置独立。
4. 点击“添加信号”，搜索并勾选信号。信号组的替换、追加、保存、删除、导入和导出都在这个对话框里。
5. 点击“开始回放”，用“暂停”和“停止”控制当前窗口。各窗口可同时独立回放。同一窗口内多个 BLF 按最早采集时间串联；时间重叠的记录需放在不同窗口。
6. 左侧查看信号列表，勾选后显示对应轨道。曲线按阶梯绘制，空档切开。可用游标查看数值，并测量时间间隔。
7. 显示设置可切换浅色或深色主题。主题选择记在本机。
8. 通过标题栏“项目”打开或另存当前窗口的 DBC 映射和信号选择；“保存项目”写入当前项目。

项目文件扩展名为 `.canflow.json`。独立信号组文件使用 `.canflow-signals.json`。程序优先使用相对 DBC 路径，并保留绝对路径作为后备；DBC 缺失或定义发生变化时会保留未解析信号并提示重新配置。

## 许可

CANFlow 源码公开，按 [PolyForm Noncommercial License 1.0.0](LICENSE.md) 授权，仅允许许可证规定的非商业用途。商业使用需要另行取得仓库所有者的许可。此许可证不是 OSI 开源许可证。

## GPUI 桌面版

当前正式发布是 GPUI 桌面版 **3.2.0**。`rust/` 是该应用的 Cargo 工作区，说明见 [rust/README.md](rust/README.md)。

Windows 包走单独的 workflow。工件、预发布标签 `canflow-rs-<提交>` 和正式标签 `v3.2.0` 发布的都是 `canflow-rs-windows-x86_64.zip`（`canflow-rs.exe`）。

