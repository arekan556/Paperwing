# Paperwing 移动端隐私说明

[English](#english) · [使用指南](../docs/PLATFORMS.md) · [电脑浏览器扩展隐私政策](https://arekan556.github.io/Paperwing/privacy.html)

适用于 Android、iPhone、iPad、系统分享入口和手机上的 Paperwing 浏览器扩展。你可以在手机或平板上独立下载，无需账号，也无需连接电脑。

## 选择与确认

- 手动输入、粘贴或从其他应用分享时，Paperwing 会处理链接、主机名、文件名和勾选状态。应用不会在后台持续读取手机剪贴板。手机端仅接受 HTTPS 链接。
- 你打开扩展并查找文件时，扩展按需读取当前网页中可识别的资源地址和下载属性，在本机筛选。它不请求浏览历史库、Cookie 或全站常驻权限。请不要通过扩展传递带有个人凭据、一次性令牌或分享密码的链接。
- Safari 通过应用内的原生消息通道将链接写入同机共享草稿箱。iOS 和 iPadOS 的系统分享入口也能保存草稿。你可以稍后处理或丢弃草稿。无法访问共享草稿箱时，部分外部链接仅保留在内存中。
- 在其他支持的手机浏览器中，点「打开 Paperwing」会通过自定义链接把选中地址交给操作系统。其他已安装的应用也可能注册相同的协议。请核对接收者。选择「复制」时，链接将进入系统剪贴板。选择「分享」时，接收应用由你选择。
- 确认之前不会创建文件下载任务。确认后，系统下载服务会访问对应的文件服务器及可能的重定向目标。对方可以接收到 IP 地址、请求路径和查询参数等网络请求信息。扩展不会附带浏览器 Cookie 或登录凭据。

## 文件、记录与权限

**Android** 使用系统下载管理器和应用自己的任务库。应用需要联网权限，读取系统网络状态是为了说明断网、待验证、移动网络限制等等待原因。Android 8 和 9 存入公共下载目录时可能请求存储权限。较新版本使用系统媒体库写入。下载先保存在应用专属的临时目录，文件检查通过后再保存到「下载 / Paperwing」。保存时会短暂占用两份文件的空间。

**iPhone 和 iPad** 使用系统后台下载服务。主应用和扩展通过共享容器交换待确认的链接。完成的文件保存在应用文稿目录，可从「文件」中查看。打开或分享前，应用会核对文件标识、大小及时间，降低误用同名替换文件的风险。

任务记录可能包含完整网址及参数、文件名、时间、大小、进度和错误信息。记录在本机保留，直至你移除。移除应用内记录会保留已经保存的文件。系统下载服务及浏览器可能有独立的历史记录。分享文件会把内容交给所选的系统服务或应用。清除应用数据或卸载前，请先备份重要文件。系统备份规则由设备及其设置决定。

Paperwing 手机应用与扩展不包含广告或第三方统计服务。问题反馈可使用 [GitHub Issues](https://github.com/arekan556/Paperwing/issues)。这是公开页面，请先遮挡私人地址、令牌、本地路径和个人信息。

## English

This notice covers Paperwing for Android, iPhone and iPad, including mobile browser and system share extensions. Mobile downloads run on the device without a PC or a Paperwing account.

### Selecting links

Paperwing processes links you enter, paste or share, file names, server names and your selections. It does not continuously read the mobile clipboard. The mobile app accepts HTTPS links. When you use the mobile extension, it reads candidate resource URLs and download attributes from the active page and filters them locally. It does not request browser history database access, cookies or standing access to all sites. Use public links only. Avoid passwords, private tokens and one-time access links.

Safari sends your selection through the native extension to a shared draft folder on this device. The iOS and iPadOS share extension can also save drafts there. Review or discard a draft in the app. If the shared container is unavailable, some incoming links can remain in memory for this session only.

Other supported mobile browser extensions can use a custom URL scheme. Another installed app could register the same scheme. Check the recipient. Copying puts links on the system clipboard. Sharing passes them to the recipient you choose.

The app starts a download only after confirmation. The system transfer service contacts the file host and may follow redirects. Hosts can receive your IP address, request path and query parameters. Paperwing does not forward browser cookies or sign-in credentials.

### Files, permissions and retention

Android uses Download Manager, an app-local task database, internet access and network state information. Network status helps explain delays. Android 8 and 9 may request storage access to save into the public downloads folder. Newer versions use MediaStore. Files are checked in temporary app storage before publication to Downloads/Paperwing. Allow extra disk space for the temporary copy.

iPhone and iPad use background URL sessions. The app and extensions exchange drafts through an App Group. Completed downloads live in the app's Documents folder, accessible from Files. The app checks file identity, size and timestamps before opening or sharing to detect replacement.

Local history can contain full URLs with parameters, file names, sizes, timing, progress and error information until you remove a record. Removing history keeps saved files. System services and browsers may maintain their own history. Sharing a file sends its contents to the chosen service or app. Back up important files before clearing app data or uninstalling. Device backup settings apply.

The mobile app and extensions have no advertising or third-party analytics. [GitHub Issues](https://github.com/arekan556/Paperwing/issues) is public. Remove private links, tokens, paths and personal details before posting.
