import Foundation

/// A newer Splitwire on GitHub, for the update banner.
struct AppUpdate: Equatable {
    /// "0.4.0"
    let version: String
    /// The release's page on GitHub.
    var url: URL { Updates.releasePage(version) }
}

/// "Check for updates": asks GitHub which Splitwire release is the newest, as the Android app
/// does (`android/.../update/Updates.kt`). One HEAD request to github.com with no account and
/// nothing about the Mac in it (GitHub sees the address it comes from). Splitwire never
/// downloads or runs anything: the panel says a new version is out and how to install it.
enum Updates {
    /// Once a day; after a try that didn't reach GitHub, not again for an hour.
    static let every: TimeInterval = 24 * 60 * 60
    static let retry: TimeInterval = 60 * 60

    /// The command that installs (and updates) Splitwire, for the banner's "Copy command".
    static let installCommand = "curl -fsSL https://raw.githubusercontent.com/arpanz/Splitwire/main/install.sh | bash"

    private static let latestPage = URL(string: "https://github.com/arpanz/Splitwire/releases/latest")!

    /// This build's version ("0.3.0").
    static var installed: String {
        Bundle.main.object(forInfoDictionaryKey: "CFBundleShortVersionString") as? String ?? "0"
    }

    /// "v0.2.0", "0.2", "0.2.0-beta" to [0, 2, 0] etc. (suffix ignored); nil if it isn't a version.
    static func parse(_ version: String) -> [Int]? {
        var t = Substring(version.trimmingCharacters(in: .whitespaces))
        if t.first == "v" || t.first == "V" { t = t.dropFirst() }
        let core = t.split(separator: "-", maxSplits: 1, omittingEmptySubsequences: false).first ?? ""
        let plain = core.split(separator: "+", maxSplits: 1, omittingEmptySubsequences: false).first ?? ""
        let parts = plain.split(separator: ".", omittingEmptySubsequences: false)
        guard (1...4).contains(parts.count) else { return nil }
        var out: [Int] = []
        for p in parts {
            guard !p.isEmpty, p.allSatisfy({ $0.isASCII && $0.isNumber }), let n = Int(p) else { return nil }
            out.append(n)
        }
        return out
    }

    /// Whether `latest` is a higher version than `installed`; false if either isn't a version.
    static func isNewer(_ latest: String, than installed: String) -> Bool {
        guard let a = parse(latest), let b = parse(installed) else { return false }
        for i in 0..<max(a.count, b.count) {
            let x = i < a.count ? a[i] : 0, y = i < b.count ? b[i] : 0
            if x != y { return x > y }
        }
        return false
    }

    /// "https://github.com/arpanz/Splitwire/releases/tag/v0.2.0" to "v0.2.0"; nil if it isn't a
    /// version tag.
    static func tag(fromLocation location: String) -> String? {
        guard let r = location.range(of: "/releases/tag/") else { return nil }
        var tag = location[r.upperBound...].split(whereSeparator: { $0 == "?" || $0 == "#" }).first.map(String.init) ?? ""
        while tag.hasSuffix("/") { tag.removeLast() }
        return !tag.isEmpty && !tag.contains("/") && parse(tag) != nil ? tag : nil
    }

    /// "0.4.0" to its release page (tags are "v0.4.0").
    static func releasePage(_ version: String) -> URL {
        URL(string: "https://github.com/arpanz/Splitwire/releases/tag/v\(version)")!
    }

    /// Asks GitHub for the newest release's version ("0.4.0"); `done` gets nil if GitHub couldn't
    /// be reached or answered oddly. On a URLSession queue.
    ///
    /// Reads where /releases/latest redirects (…/releases/tag/v0.4.0) rather than calling GitHub's
    /// API: the API allows 60 requests an hour per address without an account, and a campus or
    /// office network shares one address among everyone. Like the API, /releases/latest skips
    /// drafts and pre-releases.
    static func fetchLatest(_ done: @escaping (String?) -> Void) {
        var req = URLRequest(url: latestPage, cachePolicy: .reloadIgnoringLocalCacheData, timeoutInterval: 15)
        req.httpMethod = "HEAD"
        req.setValue("Splitwire-macOS/\(installed)", forHTTPHeaderField: "User-Agent")
        let session = URLSession(configuration: .ephemeral, delegate: NoRedirects(), delegateQueue: nil)
        session.dataTask(with: req) { _, response, error in
            session.finishTasksAndInvalidate()
            let http = response as? HTTPURLResponse
            let location = http?.value(forHTTPHeaderField: "Location")
            let tag = http.flatMap { (300...399).contains($0.statusCode) ? location.flatMap(tag(fromLocation:)) : nil }
            if tag == nil {
                Log.write("update check: no answer (\(error.map { $0.localizedDescription } ?? "HTTP \(http?.statusCode ?? 0), location \(location ?? "none")"))")
            }
            done(tag.map { String($0.drop(while: { $0 == "v" || $0 == "V" })) })
        }.resume()
    }

    /// Keeps the 302 from /releases/latest instead of following it.
    private final class NoRedirects: NSObject, URLSessionTaskDelegate {
        func urlSession(_ session: URLSession, task: URLSessionTask, willPerformHTTPRedirection response: HTTPURLResponse,
                        newRequest request: URLRequest, completionHandler: @escaping (URLRequest?) -> Void) {
            completionHandler(nil)
        }
    }
}
