# Peregrine Falcon 离线发布指南

在 Windows x64 发布机上，从项目根目录运行 `prepare-release.ps1`。它会在本地创建一个可供上传的新目录，不会上传文件、注册浏览器扩展、生成新密钥或修改系统级环境变量。

## 更新默认关闭

全新安装默认使用**手动更新**。即使程序内置了更新地址，启动应用时更新模块也不会联网。打包脚本不会改变用户已经保存的选择。用户可以在「软件更新」中切换模式。

| 模式 | 何时检查 | 何时下载和安装 |
| --- | --- | --- |
| 手动更新（默认） | 用户点击检查或选择本地清单 | 用户确认下载与安装。 |
| 仅检查 | 自动检查签名清单 | 用户决定是否下载和安装。 |
| 自动下载 | 自动检查签名清单 | 发现新版本后自动下载并校验，等待用户确认安装。 |
| 空闲安装 | 自动检查签名清单 | 自动下载并校验。应用在后台空闲至少 60 秒、没有活动任务和对话框时安装，完成后重启。 |

在线检查需要清单地址。单独填写完整包地址不能替代签名清单，也不会启用自动更新。本地清单始终只读取同目录中的文件，适合断网验收。

## 生成发布目录

1. 准备 Windows MSVC 编译工具、Rust 和 `Cargo.lock` 对应的本地依赖缓存。脚本使用 `cargo build --locked --offline`。在断网前可单独运行 `cargo fetch --locked` 填充缓存。
2. 更新 `Cargo.toml` 的 `[package].version`，同步 `Cargo.lock` 并完成测试。客户端只接受高于当前版本的更新。若扩展有变化，也要递增 `browser/extension/manifest.json` 里的扩展版本。
3. 使用保存原始发布私钥的 Windows 账户。脚本会核对私钥与 `assets/update-key.bin`，并检查应用的版本资源和内置公钥。密钥缺失时请先看下文的密钥说明。

```powershell
.\prepare-release.ps1 -Fresh .\dist\candidate-01 -Notes '修复断点续传，改进浏览器接管'
```

`-Fresh` 是 `-OutputDirectory` 的别名。省略时默认写到 `dist\v<版本>-windows-x64`。请使用本地路径，目标目录必须尚不存在。脚本在同级临时目录中构建发布内容，通过校验后才将其移动到指定路径。包含字面双引号的说明建议用 PowerShell 7.3 及以上版本，脚本会校对签入清单的说明是否与原文一致。

要生成增量包，请将上一次**实际发布的桌面 ZIP** 解压，再把含 `Peregrine Falcon.exe` 的目录传给 `-Base`。将示例域名替换成你控制的更新地址。

```powershell
.\prepare-release.ps1 `
    -Fresh .\dist\candidate-02 `
    -Base .\previous\PeregrineFalcon `
    -FeedUrl 'https://updates.example.org/peregrine/manifest.json' `
    -Days 90 `
    -Notes '改进下载队列'
```

- `-FeedUrl` 为 HTTPS 清单直链，仅在本次构建设置 `PEREGRINE_UPDATE_URL`。用户自行填写的清单地址优先。只传此参数时，工具先生成完整包，再将它的实际文件名与清单所在目录组合成 `full_url` 写入签名清单。
- `-FullUrl` 指向完整的 `.pff` 文件，可以是独立 CDN 上的固定地址，也可在路径中使用一次 `{file}`。工具仅在显式传入此参数时设置 `PEREGRINE_FULL_UPDATE_URL`，预置原始地址或模板。清单签入的是展开后的最终 HTTPS 地址。两个构建环境变量都会在脚本结束时恢复。
- 两个地址均不可包含登录信息、查询参数、片段或控制字符。两个参数都省略时，构建不会预置任何更新地址，签名清单也会省略 `full_url`。客户端仍可使用清单旁边的 `.pff`。
- `-Days` 为签名清单有效天数，默认 90 天，可选 1 到 180 天。签发时间与过期时间使用 UTC。发布机时钟应准确，签发时间超前超过 5 分钟会被客户端拒绝。
- `-Base` 可省略。没有基准、目标与基准相同，或压缩补丁节省流量不足 10% 时，仅生成完整包。指定的基准损坏或缺少必须文件时，修复该目录或移除参数再运行。
- `-KeyPath` 可指定其他位置的受保护私钥，仍需与项目公钥匹配。

已有经过测试、来自同一源码版本的二进制时，用下面的方式跳过 Cargo。传入可信的发布工具，因为它会使用本机签名密钥。此模式下传入的 `-FeedUrl` 和 `-FullUrl` 必须与二进制中预置的原始地址或模板一致，脚本不会改写程序。

```powershell
.\prepare-release.ps1 -Fresh .\dist\candidate-03 -SkipBuild `
    -AppExe .\target\release\peregrine-falcon.exe `
    -ToolExe .\target\release\pf-release.exe `
    -Base .\previous\PeregrineFalcon -Notes '修复任务暂停后恢复'
```

## 选择完整包地址

在线更新优先使用用户指定的完整包地址，其次尝试已验签的 `full_url`。若清单未声明该地址且用户沿用预设更新源，应用还可使用内置的 `PEREGRINE_FULL_UPDATE_URL`。最后会尝试清单同目录的 `full.name`。镜像返回的数据必须符合签名清单中的长度和 SHA-256 摘要，校验失败的文件不会安装。

例如，下面的配置会把 `.pff` 指向独立 CDN，`.pfd` 仍跟随清单目录。把两个示例域名换成实际使用的域名。

```powershell
.\prepare-release.ps1 -Fresh .\dist\candidate-cdn `
    -FeedUrl 'https://updates.example.org/peregrine/manifest.json' `
    -FullUrl 'https://cdn.example.org/peregrine/{file}' `
    -Base .\previous\PeregrineFalcon
```

若使用 `-FullUrl 'https://cdn.example.org/peregrine/current.pff'`，需要把同一个完整包额外放在 `current.pff` 对应的位置。建议保留按摘要命名的文件，让老版本清单仍能获取匹配的内容。底层 `pf-release make` 对应参数为 `--feed-url` 和 `--full-url`。脚本还会传入 `--public`，用于核对签名密钥与程序内置公钥。

## 上传前检查

| 文件 | 用途 |
| --- | --- |
| `Peregrine-Falcon-<版本>-windows-x64.zip` | 便携版，供用户初次安装或手动升级。完整解压后运行 `PeregrineFalcon\Peregrine Falcon.exe`。 |
| `Peregrine-Falcon-Extension-<扩展版本>.zip` | 独立扩展包，`manifest.json` 位于 ZIP 根目录。 |
| `pf-<SHA256>.pff` | 更新器专用的完整压缩镜像，每次发布都会生成。`-FullUrl` 必须返回它的原始字节，不能指向便携 ZIP。 |
| `pf-<SHA256>.pfd` | 仅针对本次基准制作的增量包。满足节省流量条件时才生成。 |
| `manifest.json` | Ed25519 签名的桌面更新清单。 |
| `SHA256SUMS` | 同目录其他文件的 SHA-256 摘要，方便人工传输校验。 |

ZIP 文件名将 `1.0.0` 简写为 `1.0`，补丁版本如 `1.0.1` 保持完整。清单始终使用完整的语义化版本号。

1. 在一份装有相同公钥的较旧应用副本中选择本地 `manifest.json`，核对目标版本、更新说明和包大小。使用与 `-Base` 完全一致的安装目录验证增量路径，再用其他旧版副本验证完整包路径。客户端发现补丁不可用时会回退到同一份已签名清单指定的完整包。
2. 仅上传发布目录中的成品。保留原文件名，先放好完整包和可选补丁，最后更新 `manifest.json`。即便另设 CDN，也建议将完整包放在清单同目录，供回退使用。清单缓存应及时刷新，仍在有效期内的清单所引用的文件应保留。
3. 签名覆盖应用、平台、版本、说明、时效、镜像摘要与长度、各个更新包的文件名、摘要与长度、增量基准摘要和可选的 `full_url`。如需改地址或延长有效期，使用原密钥重新生成清单。外层 `SHA256SUMS` 方便校验传输，两个 ZIP 的独立分发需要另行确保来源可信。脚本不会进行 Windows Authenticode 签名。

## 以后使用 GitHub Releases

准备好自己的公开仓库后，可从 PowerShell 输入实际的仓库所有者和仓库名。以下命令只在本地打包。示例假设上次发布的桌面包已解压到 `.\previous\PeregrineFalcon`。首次发布时删去 `-Base` 所在行。

```powershell
$repository = Read-Host '输入 GitHub 所有者和仓库名，格式为 owner/repo'
if ($repository -notmatch '^[A-Za-z0-9-]+/[A-Za-z0-9_.-]+$') { throw 'Invalid repository name.' }
$assets = "https://github.com/$repository/releases/latest/download"
.\prepare-release.ps1 -Fresh .\dist\github-candidate `
    -FeedUrl "$assets/manifest.json" `
    -FullUrl "$assets/{file}" `
    -Base .\previous\PeregrineFalcon `
    -Notes '修复断点续传，改进浏览器接管'
```

1. 在目标仓库创建对应版本的 Release 草稿。附上生成目录中的各个文件，保留 `manifest.json`、`.pff`、可选 `.pfd` 的原名和层级。请直接上传文件，不要再将它们套进另一个 ZIP。
2. 核对版本和摘要后再发布，并确认该稳定版本被标记为 Latest。使用不带登录信息的浏览器检查 `$assets/manifest.json` 及清单列出的资源。详见 GitHub 的[最新版本直链规则](https://docs.github.com/en/repositories/releasing-projects-on-github/linking-to-releases)和[发布管理说明](https://docs.github.com/en/repositories/releasing-projects-on-github/managing-releases-in-a-repository)。
3. 更新器允许 HTTPS 同源跳转，并允许标准端口的 `github.com` 跳转至 `release-assets.githubusercontent.com` 或 `objects.githubusercontent.com`。独立 CDN 请提供最终直链。变更跨域跳转白名单前先核实目标域名并测试，避免放开任意跳转。

**兼容旧客户端。** 新客户端可以读取没有 `full_url` 的老清单。早期严格拒绝未知字段的客户端可能拒绝新清单。若仍需支持这些客户端，可先使用省略两个 URL 参数的过渡版本，保留旧地址和同目录完整包，让用户升级到支持新字段的版本。新旧更新源需要并存时可分目录维护。新增程序文件也要同步检查 `src/update/image.rs` 的安装文件白名单、打包脚本和旧版解包逻辑，避免旧客户端拒绝新镜像。

## 官网与手动下载入口

中英文 README 使用仓库的 `/releases/latest` 发行页，不将版本号固定在 `/releases/latest/download/<文件名>` 中。发行页 Assets 提供本次真实的桌面 ZIP、独立扩展 ZIP 及 `SHA256SUMS`，其中扩展版本不必与桌面版本相同。

GitHub Pages 官网页面从该仓库的公开 `/releases/latest` API 获取最新稳定发行记录，从同一次响应中解析实际 ZIP、校验清单和校验摘要（如果 GitHub 提供）；未获取或资源不明确时使用发行页作为回退，不显示旧版本的大小或摘要作为最新值。发布新版无需改动官网下载按钮上的文件名；发布前确认两个 ZIP 和校验清单均已上传，并使用无登录浏览器实际点击官网与中英文 README 检查。官网演示中的旧版示例与真实下载入口分开。在 `gh-pages` 的源码目录执行 `node --test tests/release-links.test.cjs`，覆盖版本变化、资源不完整、来源不符和 API 失败回退。

这只是手动分发入口，**不修改**已签名的 `manifest.json`、`pf-<SHA256>.pff` / `.pfd` 文件名、签名或客户端更新地址。请继续使用上面的离线打包和签名流程；不要将便携 ZIP 作为更新器完整包。若将来变更已签名的 URL，必须由原发布密钥重新签发，而不是编辑现有清单。

## 浏览器扩展与桌面更新分开管理

**手动加载**时，使用桌面包中的 `browser/extension`，或将扩展 ZIP 解压到固定目录。在桌面端为 Chrome 或 Edge 启用本机消息连接，然后在 `chrome://extensions/` 或 `edge://extensions/` 中开启开发者模式，选择包含扩展 `manifest.json` 的目录。当前解压版 ID 为 `ibmcjdmkoiibgppmlaojiffhajnemknk`。独立扩展目录需要手动替换文件并重新加载，桌面包内的扩展文件随桌面更新替换后也要到浏览器重新加载。安装和移除步骤见[浏览器说明](../browser/README.md)。

**商店发布**需要分别通过 Chrome Web Store 和 Edge Add-ons 提交扩展并核对分配的 ID。当前版本只接受上面的固定来源。若商店分配了不同 ID，在上线前同步调整并测试 `src/bridge.rs`、`src/browser_install.rs`、`browser/register.ps1`、发布脚本和相关测试里的 ID 校验。仅允许实际受信任的来源，避免通配符。商店版更新由各商店分发。可查阅 [Chrome 扩展公钥与 ID](https://developer.chrome.com/docs/extensions/reference/manifest/key)、[Chrome 本机消息](https://developer.chrome.com/docs/extensions/develop/concepts/native-messaging) 和 [Edge 本机消息](https://learn.microsoft.com/en-us/microsoft-edge/extensions/developer-guide/native-messaging)。

## 发布密钥

项目公钥 `assets/update-key.bin` 为 32 字节 Ed25519 原始公钥。默认私钥路径为 `%LOCALAPPDATA%\PeregrineFalconPublisher\release-v1.dpapi`，由当前用户的 [Windows DPAPI](https://learn.microsoft.com/en-us/windows/win32/api/dpapi/nf-dpapi-cryptprotectdata) 保护。请限制发布账户权限并妥善保留该账户的恢复条件。单独复制此文件到另一台电脑或换账户通常无法恢复签名能力。私钥及其备份都不能进入源码、安装目录或上传目录。

已有发布渠道时，若文件缺失或配对失败，请恢复原发布账户和密钥。重置公钥后，已安装的旧应用无法验证新密钥签发的清单。需要更换信任密钥时，应先安排独立可信的迁移和重新分发流程。

仅供**首次创建独立发布渠道，且公私钥文件都不存在**时显式初始化。以下命令不会覆盖已有密钥。

```powershell
cargo build --locked --offline --release --features release-tools --bin pf-release
if ($LASTEXITCODE -ne 0) { throw 'Build failed.' }
$target = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { '.\target' }
$tool = Join-Path $target 'release\pf-release.exe'
$keyDir = Join-Path $env:LOCALAPPDATA 'PeregrineFalconPublisher'
$private = Join-Path $keyDir 'release-v1.dpapi'
$public = '.\assets\update-key.bin'
if ((Test-Path -LiteralPath $private) -or (Test-Path -LiteralPath $public)) { throw 'An existing key must be preserved.' }
if (!(Test-Path -LiteralPath $keyDir)) { New-Item -ItemType Directory -Path $keyDir | Out-Null }
& $tool keygen $private $public
if ($LASTEXITCODE -ne 0) { throw 'Key creation failed.' }
& $tool verify-key $private $public
```

初始化后只把公钥加入源码。日常发布直接运行 `prepare-release.ps1` 即可。
