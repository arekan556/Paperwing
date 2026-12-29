# Paperwing 移动端本地构建

[平台试用指南](../docs/PLATFORMS.md) · [浏览器扩展](../browser/mobile/README.md) · [隐私说明](PRIVACY.md)

两端的花体字标与桌面端共用同一份矢量路径。更新桌面字标或收件箱插画后，在仓库根目录运行 `python -B tools/mobile_assets.py`，再用 `python -B tools/mobile_assets.py --check` 核对移动端资源。

## Android

在仓库根目录使用 JDK 21、Python 3.11 以上、Android SDK Platform 35、Build Tools 35.0.1 或 35.0.0。将 JDK 工具加入 PATH，使用 `ANDROID_HOME` 指向 SDK 根目录。

```powershell
python -B tools/android_preview.py --output .\dist\android
```

脚本先运行 Java 离线检查，然后编译资源与 DEX、对齐、签名，并校验 `dist/android/Paperwing-Android-preview.apk`。目标为 Android 8 及以上。开发工具与依赖就绪后可以离线执行。

本地测试密钥默认放在用户目录的 `.android/paperwing-preview` 下，也可用 `--test-keys` 指定单独的私有构建目录。每次构建指定一个新的输出目录。不要把密钥或包含密钥的目录提交到仓库。这个 APK 只供试用。GitHub 构建机生成的临时测试证书可能与其他构建不同。不同签名不能直接覆盖安装，请先备份文件和任务资料。

在隔离的 Android 模拟器中安装 APK，联网后解锁并保持竖屏，关闭其他下载。Android 8 和 9 需预先授予存储权限。用实际模拟器序列号替换下面的示例。测试会从官网取一张示例图，检查三条链接合并为两条、取消勾选后重复分享不会重新选中、确认后仅保存一份、文件 SHA-256 正确，并重启应用核对同一行的已完成状态和打开按钮。测试保留样本和历史。

```sh
python -B qa/android_download.py --serial emulator-5554
```

手动验收时，分别从「新建下载」和系统分享打开公开 HTTPS 文件，检查确认前不会开始下载、勾选状态在旋转后保留、确认后后台下载。再验证同名编号、撤销、重试、断网提示和网页响应未写入公共目录。Android 8 和 9 另测存储权限拒绝和再次授权。

## iPhone 与 iPad

在 Mac 上使用 Xcode 16.4 或更高版本、XcodeGen 和已安装的 iOS 模拟器。应用部署目标为 iOS 16。Safari 网页资源随 Xcode 项目打包。

```sh
python3 -B tools/package_mobile_extensions.py --check
cd mobile/apple
xcodegen generate
open Paperwing.xcodeproj
```

选择 **Paperwing** 方案和模拟器。运行单元测试仅需本机临时文件。界面测试会输入两次相同的官网示例文件，核对去重和选择状态，确认下载后重新打开应用。请用干净的模拟器运行。界面测试需要联网。

为自己设备构建时，在 Xcode 中设置所属开发团队、唯一的 `PAPERWING_BUNDLE_ID` 和已登记的 `PAPERWING_APP_GROUP`。应用、分享扩展和 Safari 扩展应具备同一 App Group 的权限。请在签名前核对三个目标的 App ID 和配置文件。运行后，到 Safari 的扩展设置中启用 Paperwing，选择测试页面中的文件并在 App 中复核草稿。iOS 模拟器构建产物不能直接装到手机。

## 扩展包

```sh
node --test browser/tests/*.test.mjs
python3 -B tools/package_mobile_extensions.py
python3 -B tools/package_mobile_extensions.py --check
```

共用扩展源在 `browser/mobile/shared`，每种浏览器使用单独的权限清单。打包工具会同步 `mobile/apple/WebExtension`，请将同步后的资源一起提交。Safari ZIP 只包含网页资源，安装依赖 Apple 宿主应用和原生消息处理器。Firefox 和 Edge 的移动端商店签名及审核各自独立。
