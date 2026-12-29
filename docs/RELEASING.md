# Paperwing 离线发布指南

发布 Microsoft Edge 商店版扩展时，请另行按[商店打包和联调步骤](EDGE-ADDONS.md)处理。下述发布流程中的扩展 ZIP 供用户手动加载。

在 Windows x64 发布机上，从项目根目录运行 [prepare-release.ps1](../prepare-release.ps1)。它会在本地创建一个可供上传的新目录，不会上传文件、注册浏览器扩展、生成新密钥或修改系统级环境变量。只需本地便携目录时，可运行 [package-windows.ps1](../package-windows.ps1)，默认生成 `dist\Paperwing\Paperwing.exe` 和配套文件。

**Paperwing 1.0** 对应仓库 [arekan556/Paperwing](https://github.com/arekan556/Paperwing)、发布标签 [v1.0.0](https://github.com/arekan556/Paperwing/releases/tag/v1.0.0) 和清单版本 `1.0.0`。首发省略 `-Base`，只生成完整更新包。保留这次正式分发的桌面 ZIP 和校验值，供下一版制作增量包。已有本机配置的用户可按[便携版说明](../PORTABLE.md#保留已有设置和任务)保留任务和浏览器设置。

## 自动更新默认关闭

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
2. 为正式发布选择未使用的版本标签，核对 `Cargo.toml` 中 `paperwing` 的 `[package].version`，同步 `Cargo.lock` 并完成[测试](../TESTING.md)。Paperwing 更新清单中的版本优先级必须高于已安装版本，只改构建元数据不会触发升级。扩展有变化时，请递增 `browser/extension/manifest.json` 的 `version` 并核对 `version_name`。
3. 使用保存原始发布私钥的 Windows 账户。脚本会核对私钥与 `assets/update-key.bin`，并检查应用的版本资源和内置公钥。密钥缺失时请先看下文的密钥说明。

```powershell
$assets = 'https://github.com/arekan556/Paperwing/releases/latest/download'
.\prepare-release.ps1 -Fresh .\dist\v1.0.0 `
    -FeedUrl "$assets/manifest.json" `
    -FullUrl "$assets/{file}" `
    -Notes 'Paperwing 1.0'
```

`-Fresh` 是 `-OutputDirectory` 的别名。省略时默认写到 `dist\v<版本>-windows-x64`。请使用本地路径，目标目录必须尚不存在。脚本在同级临时目录中构建发布内容，通过校验后才将其移动到指定路径。包含字面双引号的说明建议用 PowerShell 7.3 及以上版本，脚本会校对签入清单的说明是否与原文一致。

后续发布更高版本时，用上次正式分发的 `Paperwing-Windows-x64.zip` 作为基准。先按该版本的 `SHA256SUMS.txt` 校验 ZIP，再完整解压，将含 `Paperwing.exe` 的 `Paperwing` 目录传给 `-Base`。自行重新构建的同版本程序可能产生不同的镜像摘要。

```powershell
.\prepare-release.ps1 `
    -Fresh .\dist\candidate-02 `
    -Base .\previous\Paperwing `
    -FeedUrl 'https://github.com/arekan556/Paperwing/releases/latest/download/manifest.json' `
    -Days 90 `
    -Notes '改进下载队列'
```

- `-FeedUrl` 为 HTTPS 清单直链，仅在本次构建设置 `PEREGRINE_UPDATE_URL`。用户自行填写的清单地址优先。只传此参数时，工具先生成完整包，再将它的实际文件名与清单所在目录组合成 `full_url` 写入签名清单。
- `-FullUrl` 指向完整的 `.pff` 文件，可以是独立 CDN 上的固定地址，也可在路径中使用一次 `{file}`。工具仅在显式传入此参数时设置 `PEREGRINE_FULL_UPDATE_URL`，预置原始地址或模板。清单签入的是展开后的最终 HTTPS 地址。两个构建环境变量都会在脚本结束时恢复。
- 两个地址均不可包含登录信息、查询参数、片段或控制字符。两个参数都省略时，构建不会预置任何更新地址，签名清单也会省略 `full_url`。客户端仍可使用清单旁边的 `.pff`。
- `-Days` 为签名清单有效天数，默认 90 天，可选 1 到 180 天。签发时间与过期时间使用 UTC。发布机时钟应准确，签发时间超前超过 5 分钟会被客户端拒绝。
- `-Base` 可省略。没有基准、目标与基准相同，或压缩补丁节省流量不足 10% 时，仅生成完整包。基准必须通过 Paperwing 产品名、原文件名和扩展清单检查。基准损坏或缺少必需文件时，重新解压原包或移除参数再运行。不要通过重命名旧程序来创建基准。
- `-KeyPath` 可指定其他位置的受保护私钥，仍需与项目公钥匹配。

已有经过测试、来自同一源码版本的二进制时，用下面的方式跳过 Cargo。传入可信的发布工具，因为它会使用本机签名密钥。`-SkipBuild`、`-AppExe` 和 `-ToolExe` 需同时指定。若使用自定义 `CARGO_TARGET_DIR`，请替换下面的目标目录。传入的 `-FeedUrl` 和 `-FullUrl` 必须与二进制中预置的原始地址或模板一致，脚本不会改写程序。以下示例使用未预置更新地址的普通发布构建。

```powershell
.\prepare-release.ps1 -Fresh .\dist\candidate-03 -SkipBuild `
    -AppExe .\target\release\paperwing.exe `
    -ToolExe .\target\release\pf-release.exe `
    -Notes '修复任务暂停后恢复'
```

## 选择完整包地址

在线更新优先使用用户指定的完整包地址，其次尝试已验签的 `full_url`。若清单未声明该地址且用户沿用预设更新源，应用还可使用内置的 `PEREGRINE_FULL_UPDATE_URL`。最后会尝试清单同目录的 `full.name`。镜像返回的数据必须符合签名清单中的长度和 SHA-256 摘要，校验失败的文件不会安装。

正式渠道使用 `https://github.com/arekan556/Paperwing/releases/latest/download/{file}`。工具会将 `{file}` 替换成按摘要命名的 `.pff` 文件。增量包始终与清单位于同一目录。底层 `pf-release make` 对应参数为 `--feed-url` 和 `--full-url`。脚本还传入 `--public`，用于核对签名密钥与程序内置公钥。

## 上传前检查

1.0 首发包含下列五个附件。GitHub 自动生成的源码归档不计入发布校验文件。

| 文件 | 用途 |
| --- | --- |
| `Paperwing-Windows-x64.zip` | 便携版，供用户初次安装或手动升级。完整解压后运行 `Paperwing\Paperwing.exe`。 |
| `Paperwing-Extension.zip` | 独立扩展包，扩展的 `manifest.json` 位于 ZIP 根目录。 |
| `pf-<SHA256>.pff` | 更新器专用的完整压缩镜像，每次发布都会生成。`-FullUrl` 必须返回它的原始字节，不能指向便携 ZIP。 |
| `manifest.json` | Ed25519 签名的桌面更新清单。 |
| `SHA256SUMS.txt` | 同目录其他四个附件的 SHA-256 摘要。桌面 ZIP 内的 `Paperwing/SHA256SUMS` 列出包内文件摘要。 |

后续版本满足增量条件时，还会生成 `pf-<SHA256>.pfd` 并在外层校验文件中列出。两个 ZIP 文件名固定，不含版本号。每个发布版本使用单独的目录和标签。桌面更新清单中的 `schema` 为 `1`，`application` 为 `paperwing`，`platform` 为 `windows-x64`，`version` 与 `Cargo.toml` 一致。检查程序版本资源中的产品名 `Paperwing` 和原文件名 `Paperwing.exe`，并确认扩展名为 `Paperwing`、格式为 Manifest V3。

1. 解压桌面 ZIP，核对包内 `SHA256SUMS`、`LICENSE` 与 `THIRD-PARTY-NOTICES.txt`。在一份装有相同公钥的较低版本 Paperwing 测试副本中选择本地 `manifest.json`，核对目标版本、更新说明和包大小。首次发布先检查完整包路径。有增量包时，再用与 `-Base` 完全一致的安装目录验证增量路径。客户端发现补丁不可用时会回退到同一份已签名清单指定的完整包。
2. 仅上传发布目录中的成品。保留原文件名，先放好完整包和可选补丁，最后更新 `manifest.json`。即便另设 CDN，也建议将完整包放在清单同目录，供回退使用。清单缓存应及时刷新，仍在有效期内的清单所引用的文件应保留。
3. 签名覆盖应用、平台、版本、说明、时效、镜像摘要与长度、各个更新包的文件名、摘要与长度、增量基准摘要和可选的 `full_url`。如需改地址或延长有效期，使用原密钥重新生成清单。外层 `SHA256SUMS.txt` 方便校验传输，两个 ZIP 的独立分发需要另行确保来源可信。脚本不会进行 Windows Authenticode 签名。

## 发布到 GitHub Releases

1. 在 [Paperwing 仓库](https://github.com/arekan556/Paperwing) 为标签 `v1.0.0` 创建标题为 **Paperwing 1.0** 的 Release 草稿。把上表五个附件直接上传，保留原名。
2. 核对版本和摘要后发布，确认该稳定版本标记为 Latest。用未登录的浏览器检查[更新清单](https://github.com/arekan556/Paperwing/releases/latest/download/manifest.json)、清单指向的完整包以及[附件校验值](https://github.com/arekan556/Paperwing/releases/latest/download/SHA256SUMS.txt)。同版本客户端应提示已是最新版本。
3. 确认[官网](https://arekan556.github.io/Paperwing/)、[中文 README](../README.md) 和[英文 README](../README.en.md) 的桌面包及扩展包链接均指向本次发布。
4. 更新器允许 HTTPS 同源跳转，并允许标准端口的 `github.com` 跳转至 `release-assets.githubusercontent.com` 或 `objects.githubusercontent.com`。检查跳转链及缓存刷新，确认下载内容与签名清单一致。

**兼容范围**　Paperwing 接受省略 `full_url` 的有效清单，要求应用标识和平台完全匹配。程序目录混有旧名称的可执行文件时，更新器会拒绝替换。新增程序文件时，同步核对[安装文件清单](../src/update/image.rs)、两个打包脚本和已发布客户端的解包逻辑。

## 浏览器扩展与桌面更新分开管理

**手动加载**时，使用桌面包中的 `browser/extension`，或将扩展 ZIP 解压到固定目录。在桌面端为 Chrome 或 Edge 启用本机消息连接，然后在 `chrome://extensions/` 或 `edge://extensions/` 中开启开发者模式，选择包含扩展 `manifest.json` 的目录。当前解压版 ID 为 `ibmcjdmkoiibgppmlaojiffhajnemknk`。独立扩展目录需要手动替换文件并重新加载，桌面包内的扩展文件随桌面更新替换后也要到浏览器重新加载。安装和移除步骤见[浏览器说明](../browser/README.md)。

**商店发布**需要分别通过 Chrome Web Store 和 Edge Add-ons 提交扩展并核对分配的 ID。当前版本只接受上面的固定来源。若商店分配了不同 ID，在上线前同步调整并测试 `src/bridge.rs`、`src/browser_install.rs`、`browser/register.ps1`、发布脚本和相关测试里的 ID 校验。仅允许实际受信任的来源，避免通配符。商店版更新由各商店分发。

## 发布密钥

项目公钥 `assets/update-key.bin` 为 32 字节 Ed25519 原始公钥。沿用原密钥和默认私钥路径 `%LOCALAPPDATA%\PeregrineFalconPublisher\release-v1.dpapi`，由当前用户的 Windows DPAPI 保护。请限制发布账户权限并妥善保留该账户的恢复条件。单独复制此文件到另一台电脑或换账户通常无法恢复签名能力。私钥及其备份都不能进入源码、安装目录或上传目录。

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
