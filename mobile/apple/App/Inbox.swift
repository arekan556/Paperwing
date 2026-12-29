import Foundation
import Combine

struct Composer: Identifiable {
    let id = UUID()
    let draft: Draft?
}

final class Inbox: ObservableObject {
    @Published private(set) var drafts: [Draft] = []
    @Published var composer: Composer?
    @Published var notice: String?
    private var memory: [Draft] = []
    private var observed = Set<UUID>()

    func refresh() {
        do {
            let saved = try DraftBox.shared().read()
            drafts = (saved + memory).sorted { $0.createdAt < $1.createdAt }
            let firstNew = drafts.first { !observed.contains($0.id) }
            observed = Set(drafts.map(\.id))
            if composer == nil, let firstNew { review(firstNew) }
        } catch {
            notice = (error as? ImportError)?.errorDescription ?? "暂时无法读取共享草稿。你仍可直接粘贴链接。"
        }
    }

    func open(_ url: URL) {
        do {
            let links = try LinkPolicy.fromRoute(url)
            let draft: Draft
            do {
                draft = try DraftBox.shared().save(links, from: .route)
            } catch {
                // A direct URL scheme must still work for an unsigned simulator build.
                guard memory.count < DraftBox.capacity else { throw ImportError.full }
                draft = Draft(source: .route, links: links)
                memory.append(draft)
                notice = "共享草稿箱不可用或已满。此批链接只在本次打开期间保留。"
            }
            drafts.append(draft)
            observed.insert(draft.id)
            if composer == nil { review(draft) }
        } catch {
            notice = error.localizedDescription
        }
    }

    func review(_ draft: Draft? = nil) {
        composer = Composer(draft: draft)
    }

    func remove(_ draft: Draft) {
        do {
            if memory.contains(where: { $0.id == draft.id }) {
                memory.removeAll { $0.id == draft.id }
            } else {
                try DraftBox.shared().remove(draft.id)
            }
            drafts.removeAll { $0.id == draft.id }
            observed.remove(draft.id)
        } catch {
            notice = "草稿未能移除，请稍后重试。"
        }
    }
}
