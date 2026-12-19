# claunch2

Windows 11 桌面启动器复刻版，使用 Rust + GPUI 自绘。

- 程序名：`claunch2`
- 当前版本：v0.18.22
- 配置：exe 同目录 `config.json`
- 剪贴板历史：exe 同目录 `clipboard.db`
- 日志：`%TEMP%\claunch2.log`

## 当前功能

- 屏幕底边左键点击弹出面板
- 12 列 × 2 行网格；行列数可调
- 分组（Tables）与程序（Items）管理
- 面板内分组标签右键菜单（插入/重命名/删除）、分组拖动排序
- 程序图标拖动：同页交换，跨页移动
- 程序右键菜单：打开父目录、删除、程序属性
- 分组/程序树右键菜单、拖动排序与落点预览
- 剪贴板历史、Win+V 接管、文本/文件列表
- 内置 8 套 Win11 风格主题
- CLaunch.ini 导入
- 配置热重载、托盘图标、单实例

## 构建

构建环境需要 Windows MSVC 目标。推荐在 Linux 上使用 `cargo-xwin`：

```bash
cd claunch-clone
export PATH=$HOME/.cargo/bin:$PATH
RUSTFLAGS="-C target-feature=+crt-static" \
CARGO_TARGET_DIR=target-static \
cargo xwin build --release --target x86_64-pc-windows-msvc
```

产出：

```text
target-static/x86_64-pc-windows-msvc/release/claunch2.exe
```

本机 Windows 构建也可使用：

```bat
cargo build --release --target x86_64-pc-windows-msvc
```

### GitHub Actions 自动发布

仓库已配置 `.github/workflows/release.yml`。

当推送以 `v` 开头的 tag 时：

```bash
git tag v0.18.22
git push origin v0.18.22
```

GitHub Actions 会：

1. 在 Ubuntu Runner 上安装 Rust / clang / cargo-xwin
2. 下载并缓存 Microsoft CRT 与 Windows SDK
3. 静态 CRT 交叉编译 Windows x64 程序
4. 生成：

```text
claunch2-v0.18.22-win64.zip
claunch2-v0.18.22-win64.zip.sha256
```

5. 上传为 Workflow Artifact
6. 自动创建或更新同名 GitHub Release，并把这两个文件附加到 Release

压缩包内容：

```text
claunch2/claunch2.exe
claunch2/config.json
claunch2/README.txt
claunch2/LICENSE-gpui-APACHE.txt
```

## 运行目录

建议把以下文件放在同一目录：

```text
claunch2.exe
config.json
app.ico
```

首次启动会尝试从 `%APPDATA%\CLaunchClone\config.json` 迁移旧配置。

## 源码结构

```text
src/main.rs                 入口、窗口创建、事件循环
src/config.rs               配置结构与读写
src/model.rs                面板数据模型
src/ui/flyout.rs            弹出面板
src/ui/settings.rs          设置窗口
src/ui/item_dialog.rs       程序属性独立窗口
src/ui/clipboard.rs         剪贴板历史 UI
src/platform/               Windows 平台实现
src/theme.rs                内置主题
vendor/gpui                 本地 patched GPUI
docs/feature-map.md         功能演进记录
tools/                      CLaunch.ini 配置生成工具
```

## 注意事项

- `vendor/gpui` 是本地 patched 版本，`Cargo.toml` 中通过 `[patch.crates-io]` 引用。
- 发布构建使用静态 CRT，避免目标机器缺少 VCRuntime。
- 配置中的程序路径支持绝对路径、System32 文件名和 PATH 查找。
