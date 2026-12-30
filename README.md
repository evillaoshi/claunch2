# claunch2

Windows 11 桌面启动器复刻版，使用 Rust + GPUI 自绘。

- 程序名：`claunch2`
- 当前版本：v0.18.22
- 配置：exe 同目录 `config.json`
- 剪贴板历史：开启持久化时 exe 同目录 `clipboard.db`（SQLite WAL）；关闭时仅内存保存、不写磁盘
- 日志：`%TEMP%\claunch2.log`

## 当前功能

- 屏幕底边左键点击弹出面板
- 12 列 × 2 行网格；行列数可调
- 分组（Tables）与程序（Items）管理
- 面板内分组标签右键菜单（插入/重命名/删除）、分组拖动排序
- 程序图标拖动：同页交换，跨页移动
- 程序右键菜单：打开父目录、删除、程序属性
- 分组/程序树右键菜单、拖动排序与落点预览
- 剪贴板历史、Win+V 接管、文本/文件列表、键盘操作/右键菜单/备注/置顶/敏感遮罩/阅后即焚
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
OCR 说明
========
钉图 OCR 按 LumaShot 原版框架实现：离线 ONNX OCR worker + ONNX Runtime + PP-OCR 检测/识别模型 + 字典，不依赖 Windows 自带 OCR 语言包。

OCR 运行文件放在 claunch2.exe 同目录（发布 ZIP 已全部包含，缺少任一项时标题显示“OCR失败”并在日志给出缺失文件）：
  lumashot_ocr_worker.exe
  onnxruntime.dll
  libwinpthread-1.dll
  msvcp140.dll / msvcp140_1.dll / vcruntime140.dll / vcruntime140_1.dll
  ocr/det.onnx / ocr/rec.onnx / ocr/dictionary.txt
  ocr/LICENSE / ocr/LICENSE-PaddleOCR.txt / ocr/ThirdPartyNotices.txt / ocr/manifest.json

钉图创建后默认自动识别文字（设置 → 截图 → “钉图后自动识别文字”，默认开启，可关闭）。
识别完成后：按住左键拖动选择文字（支持多行、反向拖动）；选区首尾各有一个蓝色圆点句柄，可拖动它们精细调整开头/结尾；双击选词、三击选整行、Ctrl+A 全选、Ctrl+C 复制选中文字、Esc 清除选择。

剪贴板历史说明
==============
- Win+V 呼出/收起面板；面板不抢焦点，可搜索（匹配文本、备注、来源应用/进程）。
- 键盘：↑↓ 选择、Enter 粘贴、Shift+Enter 仅路径/纯文本、1-9（搜索为空时）或 Alt+1-9 快贴、Del 删除、Ctrl+Z 5 秒内撤销删除、F2 编辑备注、Esc 清空搜索/关闭；点击面板外部自动收起。
- 右键菜单：粘贴、仅粘贴路径/纯文本、复制到剪贴板、置顶/取消置顶、编辑备注、显示/隐藏敏感内容、删除。
- 捕获：CF_UNICODETEXT（4MiB 上限、过滤占位符/内部图片路径、\v 转 CRLF）与 CF_HDROP；Explorer「复制为路径」等纯文本本地路径自动升级为文件条目；记录来源窗口标题/进程。
- 文件条目粘贴：设置 → 剪贴板 → 文件条目粘贴方式（仅文件 CF_HDROP / 仅路径文本 / 文件+路径文本，默认后者）。
- 隐私：可暂停记录；默认忽略 1Password/Bitwarden/KeePass 等密码管理器；可配置自定义进程黑名单；跳过带隐私标记的剪贴板内容。
- 敏感信息：识别 API Key/私钥/密码/连接串/身份证/银行卡/手机号，面板默认遮罩并可单独显示；默认 5 分钟后自动焚毁（设置可调，0=关闭；置顶可取消焚毁倒计时）。
- 内部写入抑制：截图复制、从历史复制/粘贴不会再次进入剪贴板历史。
- 剪贴板写入使用线程本地消息窗口 + 退避重试，避免 OpenClipboard(NULL) 间歇失败；粘贴使用 SendInput 分阶段 Ctrl+V、清理残留修饰键、保护瞬态弹窗/资源管理器输入框焦点，管理员窗口会提示已复制请手动 Ctrl+V。
- 数据库：SQLite 共享连接 + WAL + busy_timeout，自动迁移旧表与旧去重摘要（SHA-256）；数量上限裁剪时保护置顶条目；关闭“退出后保留历史”时仅用内存数据库并删除旧磁盘文件。


## 构建工具链说明

当前发布构建是 **MSVC ABI**：`x86_64-pc-windows-msvc` + `cargo xwin`（下载官方 MSVC CRT/SDK，使用 clang/lld-link）+ `RUSTFLAGS=-C target-feature=+crt-static`。不是 MinGW 构建，产物也不依赖 `VCRUNTIME140.dll` / `MSVCP140.dll`。详见 `docs/build.md`。

## 窗口外观

设置/属性框使用 Win11 Mica Alt，飞窗/剪贴板使用 Acrylic Transient，随 Windows 浅色/深色/高对比度自动切换；高对比度下自动回退纯色背景与高对比描边。DWM 圆角、边框、标题栏颜色由 `platform::win::apply_window_chrome` 统一设置。
