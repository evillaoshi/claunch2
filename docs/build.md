# 构建工具链说明

## 当前发布构建

- 目标：`x86_64-pc-windows-msvc`（MSVC ABI，不是 MinGW/GNU ABI）
- 交叉构建：`cargo xwin build --release --target x86_64-pc-windows-msvc`
- CRT：`RUSTFLAGS="-C target-feature=+crt-static"`，静态链接 MSVC CRT（`libcmt`/`libvcruntime`），目标机器无需安装 VC++ Redistributable。
- 链接：`cargo-xwin` 下载官方 MSVC CRT/Windows SDK 头文件与导入库，使用 clang/lld-link 链接。远程开发机不需要安装完整 Visual Studio，也没有 `cl.exe`。
- 远程构建脚本示例：

```bash
#!/bin/bash
set -e
export PATH=/root/.cargo/bin:$PATH
cd /root/workspaces/temp/claunch/claunch-clone
export CARGO_TARGET_DIR=target-static
export RUSTFLAGS="-C target-feature=+crt-static"
export XWIN_ARCH=x86_64
cargo xwin build --release --target x86_64-pc-windows-msvc
```

产物校验：

```bash
x86_64-w64-mingw32-objdump -p target-static/x86_64-pc-windows-msvc/release/claunch2.exe | grep "DLL Name" | sort -u
```

导入表中应只有系统 DLL（`KERNEL32.dll`、`user32.dll`、`gdi32.dll`、`dwmapi.dll`、`d3d11.dll`、`dxgi.dll`、`dcomp.dll`、`dwrite.dll` 等），不应出现 `VCRUNTIME140.dll` 或 `MSVCP140.dll`。

## MSVC ABI 与 MinGW 的区别

- **ABI**：MSVC ABI 与 Windows SDK、WinRT、COM、DirectX 以及系统自带 DLL 的原生接口一致；MinGW 是 GNU ABI，部分 WinRT/COM 绑定和异常/展开模型不同。
- **依赖**：当前静态 CRT 已避免额外 VC 运行库 DLL；MinGW 通常还要处理 `libgcc`/`libwinpthread`/UCRT 或 MSVCRT 的静态/动态链接选择。
- **工具链**：当前用 `cargo xwin` 获取官方 MSVC CRT/SDK + clang/lld-link；MinGW 使用 `x86_64-w64-mingw32-gcc`。本项目没有使用 MinGW 目标。
- **结论**：保持 MSVC ABI 构建；如需改用真正的 `cl.exe`，需要另行安装 Visual Studio Build Tools，但对功能/兼容性没有额外收益。
