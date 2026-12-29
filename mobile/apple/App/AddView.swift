import SwiftUI
import UIKit

struct AddView: View {
    @EnvironmentObject private var downloads: DownloadQueue
    @EnvironmentObject private var inbox: Inbox
    @Environment(\.dismiss) private var dismiss
    @FocusState private var editing: Bool
    let draft: Draft?
    let didStart: () -> Void
    @State private var input = ""
    @State private var links: [URL]
    @State private var selected: Set<URL>
    @State private var errorMessage: String?

    init(draft: Draft?, running: Set<URL>, didStart: @escaping () -> Void) {
        self.draft = draft
        self.didStart = didStart
        let candidates = draft?.links ?? []
        _links = State(initialValue: candidates)
        _selected = State(initialValue: Set(candidates).subtracting(running))
    }

    private var available: [URL] { links.filter { !downloads.isRunning($0) } }
    private var accepted: [URL] { available.filter(selected.contains) }

    var body: some View {
        NavigationStack {
            ScrollView {
                LazyVStack(alignment: .leading, spacing: 16) {
                    if links.isEmpty {
                        editor
                    } else {
                        choices
                    }
                }
                .padding(18)
            }
            .scrollDismissesKeyboard(.interactively)
            .background(Sky())
            .navigationTitle(links.isEmpty ? "新建下载" : "确认链接")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button(draft == nil ? "取消" : "稍后处理") { dismiss() }
                }
                ToolbarItem(placement: .confirmationAction) {
                    if editing {
                        Button("完成") { editing = false }
                    } else if draft == nil && !links.isEmpty {
                        Button("修改") {
                            links.removeAll()
                            selected.removeAll()
                            errorMessage = nil
                        }
                    }
                }
            }
            .safeAreaInset(edge: .bottom, spacing: 0) { footer }
        }
        .tint(Color.wingBlue)
    }

    private var boundedInput: Binding<String> {
        Binding(get: { input }, set: { value in
            guard value.utf8.count <= LinkPolicy.maxBatchBytes else {
                errorMessage = ImportError.tooLarge.localizedDescription
                return
            }
            input = value
            errorMessage = nil
        })
    }

    private var editor: some View {
        VStack(alignment: .leading, spacing: 14) {
            Text("HTTPS 文件直链").font(.headline).accessibilityAddTraits(.isHeader)
            ZStack(alignment: .topLeading) {
                TextEditor(text: boundedInput)
                    .textInputAutocapitalization(.never)
                    .autocorrectionDisabled()
                    .keyboardType(.URL)
                    .focused($editing)
                    .frame(minHeight: 156)
                    .scrollContentBackground(.hidden)
                    .accessibilityLabel("输入链接，每行一条")
                    .accessibilityIdentifier("draft.input")
                if input.isEmpty {
                    Text("每行一条链接，最多 100 条")
                        .foregroundStyle(.secondary).padding(.horizontal, 5).padding(.vertical, 8)
                        .allowsHitTesting(false).accessibilityHidden(true)
                }
            }
            .padding(10)
            .background(Color(uiColor: .secondarySystemBackground), in: RoundedRectangle(cornerRadius: 14))
            PasteButton(payloadType: String.self) { strings in
                let newText = strings.joined(separator: "\n")
                let combined = input.isEmpty ? newText : input + "\n" + newText
                boundedInput.wrappedValue = combined
            }
            .controlSize(.large)
            Text("会合并重复链接。请使用无需登录的文件地址，网页和需要登录的地址可能无法下载。")
                .font(.subheadline).foregroundStyle(.secondary)
        }
        .glassCard()
    }

    @ViewBuilder private var choices: some View {
        VStack(alignment: .leading, spacing: 10) {
            Text("\(draft?.source.rawValue ?? "粘贴") · \(links.count) 条链接")
                .font(.headline).accessibilityAddTraits(.isHeader)
            if draft != nil {
                Text("开始下载后会移除整批草稿，未勾选的链接不会下载。")
                    .font(.subheadline).foregroundStyle(.secondary)
            }
            Text("下载时可能跳转到其他站点。请核对域名和端口，只下载你信任的文件。")
                .font(.subheadline).foregroundStyle(.secondary)
            if !available.isEmpty {
                let all = accepted.count == available.count
                Button(all ? "取消全选" : "全选") {
                    selected = all ? [] : Set(available)
                }
                .frame(minHeight: 44)
            } else {
                Text("这批链接都在下载中。").font(.subheadline)
            }
        }
        .glassCard()
        ForEach(links, id: \.absoluteString) { link in
            LinkChoice(link: link, running: downloads.isRunning(link),
                       checked: Binding(get: { selected.contains(link) && !downloads.isRunning(link) }, set: { checked in
                if checked { selected.insert(link) } else { selected.remove(link) }
            }))
        }
    }

    private var footer: some View {
        VStack(alignment: .leading, spacing: 10) {
            if let message = errorMessage {
                Label(message, systemImage: "exclamationmark.circle")
                    .font(.subheadline).fixedSize(horizontal: false, vertical: true)
            }
            Button(action: links.isEmpty ? parse : start) {
                Text(links.isEmpty ? "识别链接" : "开始下载（\(accepted.count)）")
                    .frame(maxWidth: .infinity, minHeight: 36).font(.headline)
            }
            .buttonStyle(.borderedProminent)
            .tint(Color(red: 0.02, green: 0.34, blue: 0.76))
            .disabled(links.isEmpty ? input.isEmpty : accepted.isEmpty)
            .accessibilityIdentifier(links.isEmpty ? "draft.parse" : "draft.start")
        }
        .padding()
        .background(.regularMaterial)
    }

    private func parse() {
        editing = false
        do {
            links = try LinkPolicy.fromText(input)
            selected = Set(available)
            errorMessage = nil
        } catch {
            errorMessage = error.localizedDescription
        }
    }

    private func start() {
        do {
            try downloads.start(accepted)
            if let draft { inbox.remove(draft) }
            didStart()
            dismiss()
        } catch {
            errorMessage = error.localizedDescription
        }
    }
}

private struct LinkChoice: View {
    let link: URL
    let running: Bool
    @Binding var checked: Bool

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            Toggle(isOn: $checked) {
                VStack(alignment: .leading, spacing: 6) {
                    Text(verbatim: link.displayAuthority).font(.headline)
                    Text(verbatim: DownloadFiles.safeName(link.lastPathComponent))
                        .font(.subheadline).foregroundStyle(.secondary)
                    if running { Text("正在下载，已跳过").font(.caption) }
                }
            }
            .toggleStyle(CheckmarkStyle())
            .disabled(running)
            .frame(minHeight: 44)
            DisclosureGroup("查看完整地址") {
                Text(verbatim: link.absoluteString)
                    .font(.footnote.monospaced())
                    .textSelection(.enabled)
                    .padding(.top, 8)
            }
            .font(.subheadline)
            .frame(minHeight: 44)
        }
        .glassCard()
    }
}

private struct CheckmarkStyle: ToggleStyle {
    func makeBody(configuration: Configuration) -> some View {
        Button {
            configuration.isOn.toggle()
        } label: {
            HStack(spacing: 12) {
                Image(systemName: configuration.isOn ? "checkmark.circle.fill" : "circle")
                    .font(.title2)
                    .foregroundStyle(Color.wingBlue)
                    .accessibilityHidden(true)
                configuration.label
                    .frame(maxWidth: .infinity, alignment: .leading)
            }
            .frame(minHeight: 44)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityValue(configuration.isOn ? "已勾选" : "未勾选")
        .accessibilityAddTraits(configuration.isOn ? .isSelected : [])
    }
}
