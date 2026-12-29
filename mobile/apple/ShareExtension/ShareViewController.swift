import SwiftUI
import UIKit
import UniformTypeIdentifiers

final class ShareViewController: UIViewController {
    private let state = ShareState()
    private var providers: [NSItemProvider] = []
    private var pieces: [String] = []
    private var receivedBytes = 0

    override func viewDidLoad() {
        super.viewDidLoad()
        let content = ShareView(state: state, save: { [weak self] in self?.save() },
                                cancel: { [weak self] in self?.finish() })
        let host = UIHostingController(rootView: content)
        addChild(host)
        view.addSubview(host.view)
        host.view.translatesAutoresizingMaskIntoConstraints = false
        NSLayoutConstraint.activate([
            host.view.leadingAnchor.constraint(equalTo: view.leadingAnchor),
            host.view.trailingAnchor.constraint(equalTo: view.trailingAnchor),
            host.view.topAnchor.constraint(equalTo: view.topAnchor),
            host.view.bottomAnchor.constraint(equalTo: view.bottomAnchor)
        ])
        host.didMove(toParent: self)
        loadItems()
    }

    private func loadItems() {
        guard let items = extensionContext?.inputItems as? [NSExtensionItem], items.count <= 20 else {
            state.message = "一次最多分享 20 个项目。"
            return
        }
        do {
            for item in items {
                if let attachments = item.attachments, !attachments.isEmpty {
                    guard providers.count + attachments.count <= 20 else {
                        state.message = "一次最多分享 20 个项目。"
                        return
                    }
                    providers += attachments
                } else if let text = item.attributedContentText?.string {
                    try append(text)
                }
            }
            loadNext()
        } catch {
            state.message = error.localizedDescription
        }
    }

    private func append(_ text: String) throws {
        receivedBytes += text.utf8.count
        guard receivedBytes <= LinkPolicy.maxBatchBytes else { throw ImportError.tooLarge }
        pieces.append(text)
    }

    // Load one representation at a time. A URL provider may also advertise a text representation.
    private func loadNext() {
        guard !providers.isEmpty else {
            do {
                state.links = try LinkPolicy.fromText(pieces.joined(separator: "\n"))
                state.message = "存入草稿箱后，打开 Paperwing 勾选并确认下载。"
            } catch {
                state.message = error.localizedDescription
            }
            return
        }
        let provider = providers.removeFirst()
        let types = [UTType.url, .plainText, .text]
        guard let type = types.first(where: { provider.hasItemConformingToTypeIdentifier($0.identifier) }) else {
            loadNext()
            return
        }
        provider.loadItem(forTypeIdentifier: type.identifier, options: nil) { [weak self] item, error in
            var text: String?
            if let url = item as? URL {
                text = url.absoluteString
            } else if let value = item as? String {
                text = value
            } else if let value = item as? NSAttributedString {
                text = value.string
            } else if let data = item as? Data, data.count <= LinkPolicy.maxBatchBytes {
                text = String(data: data, encoding: .utf8)
            }
            let value = text
            DispatchQueue.main.async {
                guard let self else { return }
                do {
                    guard error == nil, let value else { throw ImportError.invalid }
                    if type == .url { _ = try LinkPolicy.normalize(value) }
                    try self.append(value)
                    self.loadNext()
                } catch {
                    self.state.message = error.localizedDescription
                }
            }
        }
    }

    private func save() {
        guard !state.links.isEmpty, !state.saving else { return }
        state.saving = true
        do {
            try DraftBox.shared().save(state.links, from: .share)
            finish()
        } catch {
            state.saving = false
            state.message = (error as? ImportError)?.errorDescription ?? "无法写入草稿箱，请检查剩余空间。"
        }
    }

    private func finish() {
        extensionContext?.completeRequest(returningItems: nil, completionHandler: nil)
    }
}

private final class ShareState: ObservableObject {
    @Published var links: [URL] = []
    @Published var message = "正在识别链接…"
    @Published var saving = false
}

private struct ShareView: View {
    @ObservedObject var state: ShareState
    let save: () -> Void
    let cancel: () -> Void

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 18) {
                Label("Paperwing", systemImage: "paperplane.fill")
                    .font(.title2.bold()).foregroundStyle(.blue)
                    .accessibilityAddTraits(.isHeader)
                Text(state.message).font(.body).fixedSize(horizontal: false, vertical: true)
                if !state.links.isEmpty {
                    Button(action: save) {
                        Text("保存 \(state.links.count) 条链接到草稿箱")
                            .frame(maxWidth: .infinity, minHeight: 36)
                    }
                    .buttonStyle(.borderedProminent)
                    .disabled(state.saving)
                }
                Button("取消", action: cancel)
                    .frame(maxWidth: .infinity, minHeight: 44)
                ForEach(state.links, id: \.absoluteString) { link in
                    VStack(alignment: .leading, spacing: 4) {
                        Text(verbatim: link.displayAuthority).font(.headline)
                        Text(verbatim: link.lastPathComponent).font(.subheadline).foregroundStyle(.secondary)
                    }
                    .accessibilityElement(children: .combine)
                }
            }
            .padding(24)
            .frame(maxWidth: 560)
            .frame(maxWidth: .infinity)
        }
        .background(Color.blue.opacity(0.06).ignoresSafeArea())
    }
}
