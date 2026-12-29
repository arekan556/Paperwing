import Foundation
import Combine

// UI actions and all session delegate callbacks use the main queue. The system owns the transfer.
final class DownloadQueue: NSObject, ObservableObject, URLSessionDownloadDelegate, @unchecked Sendable {
    static let shared = DownloadQueue()
    static let sessionID = (Bundle.main.bundleIdentifier ?? "app.paperwing.mobile") + ".downloads.v1"

    @Published private(set) var records: [DownloadRecord] = []
    @Published private(set) var warning: String?
    private let journal: DownloadJournal
    private let files: DownloadFiles
    private var writable = true
    private var active: [UUID: URLSessionDownloadTask] = [:]
    private var lastUpdate: [UUID: Date] = [:]
    private var lastSave = Date.distantPast
    private var restoring = false
    private var completionHandler: (() -> Void)?

    private lazy var session: URLSession = {
        let config = URLSessionConfiguration.background(withIdentifier: Self.sessionID)
        config.isDiscretionary = false
        config.sessionSendsLaunchEvents = true
        config.httpShouldSetCookies = false
        config.httpCookieStorage = nil
        config.urlCredentialStorage = nil
        config.httpMaximumConnectionsPerHost = 4
        config.requestCachePolicy = .reloadIgnoringLocalCacheData
        return URLSession(configuration: config, delegate: self, delegateQueue: .main)
    }()

    private override init() {
        let manager = FileManager.default
        let support = manager.urls(for: .applicationSupportDirectory, in: .userDomainMask)[0]
        journal = DownloadJournal(location: support.appendingPathComponent("Paperwing/Transfers.json"))
        files = DownloadFiles(directory: manager.urls(for: .documentDirectory, in: .userDomainMask)[0])
        super.init()
        restoreJournal()
    }

    private func restoreJournal() {
        do {
            let result = try journal.restore()
            records = result.records
            writable = true
            warning = result.archive == nil ? nil : "已备份损坏的下载记录。你仍可在「文件」中查看之前下载的文件。"
        } catch {
            writable = false
            warning = "无法读取下载记录。请解锁设备，检查存储空间后重新打开 Paperwing。"
        }
    }

    func handleBackgroundEvents(_ handler: @escaping () -> Void) {
        completionHandler = handler
        connect(checkFiles: false)
    }

    func connect(checkFiles: Bool = true) {
        if !writable { restoreJournal() }
        guard !restoring, writable else {
            if !writable { finishBackgroundEvents() }
            return
        }
        restoring = true
        let snapshot = Set(records.filter { $0.state == .running }.map(\.attempt))
        session.getAllTasks { [weak self] tasks in
            DispatchQueue.main.async {
                guard let self else { return }
                var missing = snapshot
                for case let task as URLSessionDownloadTask in tasks {
                    guard let index = self.index(for: task) else {
                        task.cancel()
                        continue
                    }
                    let attempt = self.records[index].attempt
                    missing.remove(attempt)
                    self.active[attempt] = task
                    self.records[index].state = .running
                    self.records[index].failure = nil
                    self.updateCounts(index, bytes: task.countOfBytesReceived, total: task.countOfBytesExpectedToReceive)
                    if task.state == .suspended { task.resume() }
                }
                self.restoring = false
                if checkFiles { self.markMissingFiles() }
                self.checkMissingTransfers(missing)
            }
        }
    }

    private func markMissingFiles() {
        var changed = false
        for index in records.indices where records[index].state == .finished {
            if files.existing(records[index].savedName) == nil {
                records[index].state = .failed
                records[index].failure = DownloadIssue.missing.localizedDescription
                changed = true
            }
        }
        if changed { persist() }
    }

    private func checkMissingTransfers(_ candidates: Set<UUID>) {
        guard !candidates.isEmpty else { return }
        // A finished task can already be absent from getAllTasks while its file callback is queued.
        DispatchQueue.main.asyncAfter(deadline: .now() + 2) { [weak self] in
            guard let self else { return }
            var changed = false
            for index in self.records.indices where self.records[index].state == .running {
                let attempt = self.records[index].attempt
                if candidates.contains(attempt), self.active[attempt] == nil {
                    self.records[index].state = .interrupted
                    self.records[index].failure = DownloadIssue.interrupted.localizedDescription
                    changed = true
                }
            }
            if changed { self.persist() }
        }
    }

    func isRunning(_ url: URL) -> Bool {
        records.contains { $0.state == .running && $0.source.absoluteString == url.absoluteString }
    }

    func start(_ selected: [URL]) throws {
        let links = try LinkPolicy.batch(selected.map(\.absoluteString)).filter { !isRunning($0) }
        guard !links.isEmpty else { throw DownloadIssue.duplicate }
        try schedule(links, replacing: nil)
    }

    func retry(_ record: DownloadRecord) throws {
        guard let index = records.firstIndex(where: { $0.id == record.id }),
              records[index].state != .running, records[index].state != .finished else { return }
        let source = try LinkPolicy.normalize(record.source.absoluteString)
        guard !isRunning(source) else { throw DownloadIssue.duplicate }
        try schedule([source], replacing: index)
    }

    private func schedule(_ urls: [URL], replacing index: Int?) throws {
        guard writable else { throw DownloadIssue.storage }
        var planned: [(DownloadRecord, URLSessionDownloadTask)] = []
        for url in urls {
            let task = session.downloadTask(with: url)
            let record = DownloadRecord(source: url, taskIdentifier: task.taskIdentifier,
                                        id: index.map { records[$0].id } ?? UUID())
            task.taskDescription = record.attempt.uuidString
            planned.append((record, task))
        }
        var next = records
        if let index {
            next[index] = planned[0].0
        } else {
            next.insert(contentsOf: planned.map { $0.0 }, at: 0)
        }
        do {
            // Only a persisted, confirmed batch may start or resume after a process restart.
            try journal.write(next)
        } catch {
            planned.forEach { $0.1.cancel() }
            throw DownloadIssue.storage
        }
        records = next
        for (record, task) in planned {
            active[record.attempt] = task
            task.resume()
        }
    }

    func cancel(_ record: DownloadRecord) {
        guard let index = records.firstIndex(where: { $0.attempt == record.attempt }),
              records[index].state == .running else { return }
        records[index].state = .cancelled
        let task = active.removeValue(forKey: record.attempt)
        lastUpdate[record.attempt] = nil
        task?.cancel()
        persist()
        if task == nil {
            // Cancellation during initial restoration still needs to reach the system session.
            session.getAllTasks { tasks in
                for task in tasks where record.accepts(description: task.taskDescription,
                                                      identifier: task.taskIdentifier,
                                                      original: task.originalRequest?.url) {
                    task.cancel()
                }
            }
        }
    }

    func forget(_ record: DownloadRecord) {
        records.removeAll { $0.id == record.id && $0.state != .running }
        persist()
    }

    func file(for record: DownloadRecord) -> URL? {
        record.state == .finished ? files.existing(record.savedName) : nil
    }

    private func index(for task: URLSessionTask) -> Int? {
        records.firstIndex {
            $0.accepts(description: task.taskDescription, identifier: task.taskIdentifier, original: task.originalRequest?.url)
        }
    }

    private func persist() {
        guard writable else { return }
        do {
            try journal.write(records)
            lastSave = Date()
            warning = nil
        } catch {
            warning = DownloadIssue.storage.localizedDescription
        }
    }

    private func updateCounts(_ index: Int, bytes: Int64, total: Int64) {
        records[index].bytes = max(0, bytes)
        records[index].expected = total > 0 ? total : nil
    }

    private func finish(_ index: Int, failure: String?) {
        let attempt = records[index].attempt
        active[attempt] = nil
        lastUpdate[attempt] = nil
        records[index].state = failure == nil ? .finished : .failed
        records[index].failure = failure
        persist()
    }

    func urlSession(_ session: URLSession, downloadTask: URLSessionDownloadTask, didWriteData bytesWritten: Int64,
                    totalBytesWritten: Int64, totalBytesExpectedToWrite: Int64) {
        guard let index = index(for: downloadTask) else { return }
        let attempt = records[index].attempt
        let now = Date()
        guard now.timeIntervalSince(lastUpdate[attempt] ?? .distantPast) >= 0.2 else { return }
        lastUpdate[attempt] = now
        active[attempt] = downloadTask
        if records[index].state != .running {
            records[index].state = .running
            records[index].failure = nil
        }
        updateCounts(index, bytes: totalBytesWritten, total: totalBytesExpectedToWrite)
        if now.timeIntervalSince(lastSave) > 5 { persist() }
    }

    func urlSession(_ session: URLSession, downloadTask: URLSessionDownloadTask, didFinishDownloadingTo location: URL) {
        guard let index = index(for: downloadTask) else { return }
        do {
            let file = try files.save(temporary: location, response: downloadTask.response)
            records[index].savedName = file.lastPathComponent
            let size = try? file.resourceValues(forKeys: [.fileSizeKey]).fileSize
            let count = size.map { Int64($0) } ?? downloadTask.countOfBytesReceived
            updateCounts(index, bytes: count, total: count)
            finish(index, failure: nil)
        } catch {
            finish(index, failure: (error as? DownloadIssue)?.localizedDescription ?? DownloadIssue.save.localizedDescription)
        }
    }

    func urlSession(_ session: URLSession, task: URLSessionTask, didCompleteWithError error: Error?) {
        guard let index = index(for: task) else { return }
        // Successful file callbacks have already transitioned to .finished. Avoid exposing signed URLs in errors.
        let text: String
        switch (error as? URLError)?.code {
        case .notConnectedToInternet, .networkConnectionLost, .timedOut:
            text = "连接中断或超时，请检查网络后重试。"
        case .cancelled:
            text = DownloadIssue.interrupted.localizedDescription
        case .cannotWriteToFile, .cannotCreateFile:
            text = DownloadIssue.save.localizedDescription
        default:
            text = "无法获取文件，请检查直链和网络后重试。"
        }
        finish(index, failure: text)
    }

    func urlSessionDidFinishEvents(forBackgroundURLSession session: URLSession) {
        finishBackgroundEvents()
    }

    private func finishBackgroundEvents() {
        let completion = completionHandler
        completionHandler = nil
        completion?()
    }
}
