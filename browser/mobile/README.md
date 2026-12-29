# Paperwing 手机浏览器扩展

[手机与平板使用指南](../../docs/PLATFORMS.md) · [移动端隐私说明](../../mobile/PRIVACY.md)

在手机上打开普通 HTTPS 网页，点浏览器的 **Paperwing** 扩展。勾选本页文件，或点 **粘贴链接**，每行输入一个公开的 HTTPS 地址。可按文件名或域名筛选，点行末箭头核对完整地址。**全选结果** 只作用于当前列表，**只看已选** 可复核发送范围。每次最多 20 条。

| 平台 | 点击后的操作 | 安装与发布 |
| --- | --- | --- |
| iOS / iPadOS 16+ 的 Safari | 点 **保存到 Paperwing**。收到保存回执后，打开同机 App 确认下载。 | 扩展随 [Apple 工程](../../mobile/apple/project.yml) 构建并签名。安装 App 后在 Safari 的扩展设置中启用。ZIP 仅用于核对 Web 资源。见 [Apple 运行说明](https://developer.apple.com/documentation/safariservices/running-your-safari-web-extension)。 |
| Android 上的 Firefox 142+ | 点 **打开 Paperwing**，核对接收应用及链接。 | ZIP 是待签名包。正式版安装须经过 [Mozilla 签名](https://extensionworkshop.com/documentation/publish/signing-and-distribution-overview/)，发布时选择 Android。 |
| Android / iOS 上的 Edge | 同样使用 **打开 Paperwing**，也可复制或分享。 | 独立移动候选包，需验证目标渠道和真机兼容性。[Microsoft 的接口表](https://learn.microsoft.com/en-us/microsoft-edge/extensions-chromium/developer-guide/api-support) 列出了 Android 的相关接口，未据此认定 iOS 可安装。 |

运行时无需电脑。扩展不自动下载。没有打开应用时，点 **复制**，打开本机 Paperwing 再粘贴。也可点 **分享**，在系统面板里选择接收应用。浏览器无法使用这两项功能时，弹窗会显示可手动复制的文本。仅在信任接收应用时分享。

在 Android 15 模拟器的 Mozilla GeckoView 示例浏览器中，扩展能列出网页资源，已验证选中两项后复制到 Paperwing 并完成下载。该环境中直接唤起应用没有成功。正式版 Firefox 和手机 Edge 的表现还需要独立验证。

若 Android 上的 Firefox 没有打开应用，可查看 **设置 → 在应用中打开链接**。[Mozilla 的说明](https://support.mozilla.org/en-US/kb/set-firefox-android-open-links-native-apps)介绍了逐次询问选项。浏览器可能另行限制扩展弹窗，使用复制或分享无需更改此设置。

## 权限与隐私

- 打开弹窗或点 **刷新** 时，扩展用 `activeTab` 和 `scripting` 读取当前 HTTPS 页主框架里的文件链接与媒体地址。页面内容不会被改写。不读取 Cookie、登录态或剪贴板，不监听后台请求，不预先访问文件服务器，不保存浏览记录。
- Safari 多用一项 `nativeMessaging` 权限，仅由弹窗调用 [Apple 原生消息通道](https://developer.apple.com/documentation/safariservices/messaging-between-the-app-and-javascript-in-a-safari-web-extension)，提交 `{op:"draft", urls:[...]}`。若回复超时，请先打开 App 查看草稿，避免重复提交。
- 其他浏览器只在用户点链接时尝试打开 `paperwing://add?url=…&url=…`。浏览器无法由此确认是否安装 Paperwing 或是否收到链接。[Android](https://developer.android.com/training/app-links/create-deeplinks) 和 [iOS](https://developer.apple.com/documentation/xcode/defining-a-custom-url-scheme-for-your-app) 上的其他应用也能注册同一协议。请只处理公开地址，遇到陌生的接收应用应取消。
- Firefox 的扩展 ID 为 `mobile@paperwing.app`。按 [Mozilla 数据传输声明](https://extensionworkshop.com/documentation/develop/firefox-builtin-data-consent/)，将用户选择的文件链接交给浏览器外的应用属于传输网站内容，清单声明 `websiteContent`。本扩展不发送页面正文、标签页标题或浏览历史。系统分享或复制后，数据由系统和所选应用处理。

## 可接受的链接

只接收带域名的公开 HTTPS 地址。检查不发起 DNS 查询，无法验证文件存在、访问权限或来源可靠性。会排除地址中的账号密码、IP 字面量、常见内网域名、异常转义和控制字符。只接受常见下载开关、文件名、语言和数字版本参数，跳过签名、令牌及用途不明的查询参数。地址片段会去掉。路径本身可能含私密信息，请自行核对。

扫描最多检查 2,000 个候选元素，返回最多 100 条、合计 256 KiB 的地址。每条最多 4,096 字节，一批最多 20 条，总计最多 64 KiB。手动粘贴遇到非法行会整批退回。自定义协议还会检查百分号编码后的 64 KiB 上限，超过时可分批发送或复制。

## 构建和验证

在仓库根目录运行。仅需 Python 3.9+ 标准库和 Node.js 20+，无需安装依赖。

```sh
python tools/package_mobile_extensions.py
python tools/package_mobile_extensions.py --check
node --test browser/tests/mobile-links.test.mjs browser/tests/mobile-popup.test.mjs browser/tests/mobile-packages.test.mjs
```

打包命令将 [共用界面与代码](shared/)、[分平台清单](manifests/) 和现有品牌图标组装成三个确定性 ZIP，输出 SHA-256，同时同步 [Safari 工程资源](../../mobile/apple/WebExtension/)。请修改共用源码后重新生成。清单与资源位于 ZIP 根层。

- `dist/mobile/Paperwing-Safari-iOS.zip`
- `dist/mobile/Paperwing-Firefox-Android.zip`
- `dist/mobile/Paperwing-Edge-Mobile.zip`

用 `--output 目录` 另选 ZIP 路径。用 `--sync-only` 只更新 Apple 资源。用 `--check` 在内存重建三个 ZIP 并核对 Apple 资源，不写入磁盘。工具不会签名或提交商店。

Node 测试模拟浏览器和原生回执。发布前应在目标设备验证窄屏、深色模式、读屏焦点、网站权限拒绝、筛选后批量交接、系统分享取消、未安装时的复制路径，以及确认前不会开始下载。
