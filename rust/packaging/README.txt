CANFlow 3.2.0 (canflow-rs.exe)
==============================

This package is the GPUI desktop app from the rust/ workspace.
The previous Python product release is CANFlow 3.1.4:
https://github.com/lingPoint/CANFlow/releases/tag/v3.1.4

This build is offline replay only. It does not record a live CAN bus
and it has no Python bindings. It does not contain BLF recordings or
DBC databases. Open your own files from the window or the command line.

License: PolyForm Noncommercial 1.0.0
https://polyformproject.org/licenses/noncommercial/1.0.0
The full text is LICENSE.md in this folder. Noncommercial use only.

Run on 64-bit Windows 10 or newer:
  Double-click canflow-rs.exe
  canflow-rs.exe --help
  canflow-rs.exe --version
  canflow-rs.exe --blf recording.blf --dbc 0:database.dbc

Graphics use Direct3D 11, which ships with Windows. No BLF, DBC, or
separate GPU runtime is included in this zip.

这是 CANFlow 3.2.0 的 GPUI 桌面版。只做离线回放，不能录制实时总线，
没有 Python 绑定。压缩包里没有 BLF 或 DBC，请自行打开本机的记录和数据库。
许可为 PolyForm Noncommercial 1.0.0，仅限非商业用途。
上一版 Python 产品发布为 v3.1.4。
