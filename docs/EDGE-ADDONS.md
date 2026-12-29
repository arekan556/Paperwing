# 在 Microsoft Edge 加载项商店发布 Paperwing

**使用 Paperwing 下载文件**　Windows x64 正式版已附带免费的 Edge 和 Chrome 扩展。请按[浏览器安装说明](../browser/README.md)手动加载，连接同一台电脑上的 Paperwing。Linux、macOS、手机和平板请先查看[试用指南](PLATFORMS.md)。

以下步骤供发布者准备桌面 Edge 商店包。测试包中的商店 ZIP 仅供审核准备。商店扩展由 Edge 管理更新，桌面端遵循[独立的签名发布流程](RELEASING.md)。

## 构建商店 ZIP

在仓库根目录运行以下命令。需要 Python 3.10 或更高版本、Node.js 和 Windows 发布工具。输出目录中不能有同名 ZIP。

```powershell
python -B qa/edge_store.py
node --test browser/tests/*.test.mjs
python -B tools/package_edge.py .\dist\edge
Get-FileHash .\dist\edge\Paperwing-Edge-*.zip -Algorithm SHA256
```

上传 `Paperwing-Edge-<版本>.zip`。根目录直接包含 `manifest.json`，另有扩展脚本、弹窗、图标及中英文语言文件。发布工具检查清单和权限，移除手动加载版使用的 `key`，不设置 `update_url`，不会修改手动加载版。桌面 ZIP、`Paperwing-Extension.zip`、宣传图和审核说明都应单独保管。

## 首次创建和连接桌面端

1. 在 [Microsoft Partner Center](https://partner.microsoft.com/dashboard/microsoftedge/public/login) 使用发布者账号创建扩展，上传商店 ZIP 并保存草稿。首次发布前核对[开发者政策](https://learn.microsoft.com/zh-cn/legal/microsoft-edge/extensions/developer-policies)及[发布流程](https://learn.microsoft.com/zh-cn/microsoft-edge/extensions/publish/publish-extension)。
2. 从官方渠道确认该产品的浏览器扩展 ID。商店签名可能改变 ID，详见[微软本机消息文档](https://learn.microsoft.com/zh-cn/microsoft-edge/extensions/developer-guide/native-messaging)。本地解压目录生成的 ID、产品编号和开发者账号 ID 都不能用来代替。若后台尚未提供可验证的扩展 ID，先保留草稿，联系微软确认获取方式。
3. 将核实的 32 位小写扩展 ID（仅 `a` 到 `p`）单独写入 [browser/edge-store-id.txt](../browser/edge-store-id.txt)，保存为 UTF-8 无 BOM。不附带协议头、斜杠或注释。未取得 ID 时请保持此文件为空，此时桌面端只信任随包扩展。
4. 重新构建桌面端，让程序按完整的扩展 ID 验证来源。`package-windows.ps1` 在打包时检查程序并将 ID 写入随包的 `register.ps1`。运行时编辑注册清单无法向程序新增可信来源。不要使用通配符。
5. 从空白 Edge 配置验证桌面端「设置 → 浏览器扩展 → 注册连接」。从旧注册升级时，选择「更新连接」。如果有其他目录的程序占用，先用原程序移除注册。保留一个启用的扩展副本，点击「重新检测」。确认商店来源与手动加载来源可以分别工作，未知来源被拒绝。

```powershell
cargo test --locked --offline --all-features
.\package-windows.ps1
.\qa\edge_registration.ps1 -WorkDirectory .\dist\qa -AppExe .\dist\Paperwing\Paperwing.exe
```

注册测试使用临时文件和内存中的注册表替身，不会改动真实浏览器注册。测试通过后，仍须用微软分配的真实来源进行联调。若需更新已发布的桌面程序，请递增版本，使用前一正式版目录作 `prepare-release.ps1 -Base` 的基准，保留已有的发布资产和签名清单。

## 审核前核对

- 商店介绍和审核备注都要说明独立桌面端、Windows x64 要求和主要界面语言。提供[官网](https://arekan556.github.io/Paperwing/)、[支持入口](https://github.com/arekan556/Paperwing/issues)及[隐私政策](https://arekan556.github.io/Paperwing/privacy.html)。确认审核员可以下载支持该商店来源的正式桌面包。
- 先验证默认关闭自动接管和网页悬浮栏。用[官网的产品短片](https://arekan556.github.io/Paperwing/#start)测试右键发送、手动查找、可选授权及撤销。桌面端取消确认时原下载应保留，确认入队后才可尝试取消匹配且仍在进行的浏览器下载。
- 按实际数据处理流程核对单一用途、逐项权限理由和数据使用声明。新的权限或脚本需重新审查，文案和隐私政策同步更新。
- 发布者确认声明和分发范围后提交审核。通过审核并核实商店页面可用后，再把公开安装入口加入官网。更新商店包时递增扩展清单版本，保留已验证的产品及扩展 ID。
