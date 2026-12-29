import SwiftUI
import QuickLook
import UIKit

extension Color {
    static let wingBlue = Color(uiColor: UIColor { traits in
        traits.userInterfaceStyle == .dark
            ? UIColor(red: 0.44, green: 0.78, blue: 1.00, alpha: 1)
            : UIColor(red: 0.02, green: 0.31, blue: 0.71, alpha: 1)
    })
}

struct Sky: View {
    @Environment(\.colorScheme) private var scheme

    var body: some View {
        let dark = scheme == .dark
        LinearGradient(colors: dark
                       ? [Color(red: 0.04, green: 0.10, blue: 0.20), Color(red: 0.09, green: 0.16, blue: 0.25)]
                       : [Color(red: 0.84, green: 0.93, blue: 1), Color(red: 0.96, green: 0.98, blue: 1)],
                       startPoint: .topLeading, endPoint: .bottomTrailing)
            .overlay(alignment: .topTrailing) {
                Circle().fill(Color.cyan.opacity(dark ? 0.08 : 0.14)).frame(width: 300)
                    .blur(radius: 64).offset(x: 90, y: -130)
            }
            .ignoresSafeArea()
            .allowsHitTesting(false)
            .accessibilityHidden(true)
    }
}

extension View {
    func glassCard() -> some View {
        let shape = RoundedRectangle(cornerRadius: 22, style: .continuous)
        return self
            .padding(18)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(.regularMaterial, in: shape)
            .overlay(shape.strokeBorder(Color.white.opacity(0.36), lineWidth: 1))
            .shadow(color: Color.blue.opacity(0.055), radius: 14, y: 6)
    }
}

private enum TaskFilter: String, CaseIterable {
    case all = "全部", running = "下载中", finished = "已完成", other = "可重试"

    func matches(_ item: DownloadRecord) -> Bool {
        switch self {
        case .all: return true
        case .running: return item.state == .running
        case .finished: return item.state == .finished
        case .other: return item.state != .running && item.state != .finished
        }
    }
}

struct HomeView: View {
    @EnvironmentObject private var downloads: DownloadQueue
    @EnvironmentObject private var inbox: Inbox
    @Environment(\.dynamicTypeSize) private var textSize
    @State private var filter = TaskFilter.all
    @State private var preview: DownloadExport?
    @State private var sharing: DownloadExport?
    @State private var discard: Draft?

    var body: some View {
        GeometryReader { frame in
            let wide = frame.size.width >= 810 && !textSize.isAccessibilitySize
            ZStack {
                Sky()
                HStack(alignment: .top, spacing: 26) {
                    if wide {
                        ScrollView {
                            VStack(alignment: .leading, spacing: 22) {
                                brand
                                newDownload
                                guidance
                            }
                            .padding(.vertical, 24)
                        }
                        .frame(width: 272)
                    }
                    ScrollView {
                        LazyVStack(alignment: .leading, spacing: 16) {
                            if !wide { compactHeader }
                            if let warning = downloads.warning { banner(warning) }
                            if let notice = inbox.notice {
                                VStack(alignment: .leading, spacing: 4) {
                                    banner(notice)
                                    Button("知道了") { inbox.notice = nil }
                                        .frame(minHeight: 44)
                                }
                            }
                            if !inbox.drafts.isEmpty { inboxSection }
                            tasks
                            if !wide { guidance }
                        }
                        .padding(.vertical, 24)
                    }
                    .refreshable {
                        await MainActor.run {
                            downloads.connect()
                            inbox.refresh()
                        }
                    }
                }
                .frame(maxWidth: 1120)
                .padding(.horizontal, wide ? 32 : 16)
            }
        }
        .tint(Color.wingBlue)
        .sheet(item: $inbox.composer) { composer in
            let running = Set(downloads.records.filter { $0.state == .running }.map(\.source))
            AddView(draft: composer.draft, running: running) {
                filter = .all
            }
        }
        .sheet(item: $sharing) { file in
            ShareFile(file: file)
        }
        .quickLookPreview(Binding(get: { preview?.url }, set: { if $0 == nil { preview = nil } }))
        .confirmationDialog("丢弃这批草稿？", isPresented: Binding(
            get: { discard != nil }, set: { if !$0 { discard = nil } }
        ), titleVisibility: .visible, presenting: discard) { draft in
            Button("丢弃 \(draft.links.count) 条链接", role: .destructive) { inbox.remove(draft) }
            Button("取消", role: .cancel) {}
        }
    }

    private var brand: some View {
        HStack(spacing: 10) {
            Image("Paperwing").resizable().scaledToFit()
                .frame(width: 46, height: 46)
                .accessibilityHidden(true)
            Image("Wordmark").renderingMode(.template).resizable().scaledToFit()
                .frame(width: 134, height: 33)
                .foregroundStyle(Color.primary)
                .accessibilityLabel("Paperwing")
                .accessibilityAddTraits(.isHeader)
        }
    }

    private var compactHeader: some View {
        ViewThatFits(in: .horizontal) {
            HStack {
                brand.fixedSize()
                Spacer()
                newDownload.fixedSize()
            }
            VStack(alignment: .leading, spacing: 16) {
                brand
                newDownload
            }
        }
    }

    private var newDownload: some View {
        Button { inbox.review() } label: {
            Label("新建下载", systemImage: "plus").font(.headline)
                .frame(maxWidth: .infinity, minHeight: 34)
        }
        .accessibilityIdentifier("download.new")
        .buttonStyle(.borderedProminent)
        .tint(Color(red: 0.02, green: 0.34, blue: 0.76))
        .buttonBorderShape(.capsule)
        .accessibilityHint("粘贴并选择 HTTPS 文件链接")
    }

    private func banner(_ text: String) -> some View {
        Label(text, systemImage: "exclamationmark.circle")
            .font(.subheadline)
            .fixedSize(horizontal: false, vertical: true)
            .glassCard()
    }

    private var guidance: some View {
        VStack(alignment: .leading, spacing: 12) {
            Label("保存在本机", systemImage: "folder.fill")
                .foregroundStyle(Color.wingBlue).font(.headline)
            Text("在「文件」中，进入「我的 iPhone」或「我的 iPad」下的 Paperwing 文件夹。")
            Divider()
            DisclosureGroup("如何从浏览器添加？") {
                Text("在 Safari 中用 Paperwing 扩展选择文件，或在系统分享菜单中选 Paperwing。打开这里，核对草稿后再开始下载。")
                    .padding(.top, 8)
            }
        }
        .font(.subheadline)
        .glassCard()
    }

    private var inboxSection: some View {
        VStack(alignment: .leading, spacing: 12) {
            Label("待确认 · \(inbox.drafts.count) 批", systemImage: "tray.full.fill")
                .font(.headline).foregroundStyle(Color.wingBlue)
                .accessibilityAddTraits(.isHeader)
            ForEach(inbox.drafts) { draft in
                Divider()
                HStack(spacing: 8) {
                    Button { inbox.review(draft) } label: {
                        VStack(alignment: .leading, spacing: 5) {
                            Text("\(draft.source.rawValue) · \(draft.links.count) 条链接").font(.headline)
                            Text(verbatim: draft.links.first?.displayAuthority ?? "").foregroundStyle(.secondary)
                                .font(.caption).lineLimit(2)
                        }
                        .frame(maxWidth: .infinity, minHeight: 44, alignment: .leading)
                        .contentShape(Rectangle())
                    }
                    .buttonStyle(.plain)
                    .accessibilityHint("打开并勾选要下载的链接")
                    Button { discard = draft } label: {
                        Image(systemName: "trash").frame(width: 44, height: 44)
                    }
                    .accessibilityLabel("丢弃来自\(draft.source.rawValue)的草稿")
                }
            }
        }
        .glassCard()
    }

    @ViewBuilder private var tasks: some View {
        let items = downloads.records.filter(filter.matches)
        Text("下载任务").font(.title2.bold()).accessibilityAddTraits(.isHeader)
        if downloads.records.isEmpty {
            VStack(spacing: 14) {
                ZStack {
                    Image("InboxBack").resizable().scaledToFit()
                    Image("InboxLetter").resizable().scaledToFit()
                    Image("InboxFront").resizable().scaledToFit()
                }
                .frame(width: 104, height: 104)
                .shadow(color: Color.blue.opacity(0.12), radius: 10, y: 8)
                .accessibilityHidden(true)
                Text("从一个链接开始").font(.title3.bold())
                Text("粘贴一条或多条 HTTPS 文件直链。\n勾选确认后，就能在这里查看进度。")
                    .multilineTextAlignment(.center).foregroundStyle(.secondary)
            }
            .frame(maxWidth: .infinity)
            .padding(.vertical, 24)
            .glassCard()
        } else {
            ScrollView(.horizontal, showsIndicators: false) {
                HStack(spacing: 8) {
                    ForEach(TaskFilter.allCases, id: \.self) { option in
                        let selected = option == filter
                        let count = downloads.records.filter(option.matches).count
                        Button { filter = option } label: {
                            Text("\(option.rawValue) \(count)").font(.subheadline.weight(.semibold))
                                .padding(.horizontal, 14).frame(minHeight: 44)
                                .background(selected ? Color.wingBlue.opacity(0.14) : .clear, in: Capsule())
                        }
                        .accessibilityAddTraits(selected ? .isSelected : [])
                    }
                }
            }
            if items.isEmpty {
                Text("这里还没有\(filter.rawValue)的任务。").foregroundStyle(.secondary).glassCard()
            }
            ForEach(items) { record in
                DownloadCard(record: record, preview: $preview, sharing: $sharing)
            }
        }
    }
}

private struct DownloadCard: View {
    @EnvironmentObject private var downloads: DownloadQueue
    @EnvironmentObject private var inbox: Inbox
    let record: DownloadRecord
    @Binding var preview: DownloadExport?
    @Binding var sharing: DownloadExport?

    private var countText: String {
        let received = ByteCountFormatter.string(fromByteCount: record.bytes, countStyle: .file)
        if record.state == .running, let total = record.expected, let fraction = record.progress {
            let percent = "\(Int(fraction * 100))%"
            return percent + " · " + received + " / " + ByteCountFormatter.string(fromByteCount: total, countStyle: .file)
        }
        return received
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            HStack(alignment: .top, spacing: 8) {
                VStack(alignment: .leading, spacing: 5) {
                    Text(verbatim: record.title).font(.headline).lineLimit(3)
                        .truncationMode(.middle)
                    Text(verbatim: record.source.displayAuthority).font(.caption).foregroundStyle(.secondary)
                }
                Spacer(minLength: 0)
                if record.state != .running {
                    Menu {
                        Button {
                            downloads.forget(record)
                        } label: {
                            Label("移除记录，保留文件", systemImage: "list.bullet")
                        }
                    } label: {
                        Image(systemName: "ellipsis.circle").frame(width: 44, height: 44)
                    }
                    .accessibilityLabel("更多操作")
                }
            }
            if record.state == .running {
                if let fraction = record.progress {
                    ProgressView(value: fraction).accessibilityLabel("下载进度")
                } else {
                    ProgressView().accessibilityLabel("正在下载，文件大小未知")
                }
            }
            Text("\(record.state.title) · \(countText)").font(.subheadline.weight(.medium))
                .foregroundStyle(Color.wingBlue)
            if let failure = record.failure {
                Text(failure).font(.subheadline).foregroundStyle(.secondary)
            }
            actions.buttonStyle(.bordered).controlSize(.large)
        }
        .glassCard()
    }

    @ViewBuilder private var actions: some View {
        switch record.state {
        case .running:
            Button("取消下载", role: .destructive) { downloads.cancel(record) }
        case .finished:
            ViewThatFits(in: .horizontal) {
                HStack { fileActions.fixedSize() }
                VStack(alignment: .leading) { fileActions }
            }
        case .failed, .cancelled, .interrupted:
            Button {
                do { try downloads.retry(record) } catch { inbox.notice = error.localizedDescription }
            } label: {
                Label("重试", systemImage: "arrow.clockwise")
            }
        }
    }

    @ViewBuilder private var fileActions: some View {
        Button {
            do { preview = try downloads.export(record) } catch { inbox.notice = error.localizedDescription }
        } label: { Label("打开", systemImage: "doc") }
        .accessibilityIdentifier("download.open")
        Button {
            do { sharing = try downloads.export(record) } catch { inbox.notice = error.localizedDescription }
        } label: { Label("分享", systemImage: "square.and.arrow.up") }
    }
}

private struct ShareFile: UIViewControllerRepresentable {
    let file: DownloadExport

    func makeUIViewController(context: Context) -> UIActivityViewController {
        UIActivityViewController(activityItems: [file.url], applicationActivities: nil)
    }

    func updateUIViewController(_ controller: UIActivityViewController, context: Context) {}
}
