import Foundation
import SafariServices

final class SafariWebExtensionHandler: NSObject, NSExtensionRequestHandling {
    func beginRequest(with context: NSExtensionContext) {
        let message = (context.inputItems.first as? NSExtensionItem)?.userInfo?[SFExtensionMessageKey]
        let result: [String: Any]
        do {
            let urls = try LinkPolicy.fromNativeMessage(message)
            let draft = try DraftBox.shared().save(urls, from: .safari)
            result = ["ok": true, "count": draft.links.count]
        } catch {
            let reason = (error as? ImportError)?.errorDescription ?? "无法保存，请检查设备空间和共享草稿箱设置。"
            result = ["ok": false, "error": reason]
        }
        let response = NSExtensionItem()
        response.userInfo = [SFExtensionMessageKey: result]
        context.completeRequest(returningItems: [response], completionHandler: nil)
    }
}
