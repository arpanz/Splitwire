import Foundation

/// Drives the Cloudflare WARP client through warp-cli.
///
/// On the network this was built on, WARP's default endpoints (162.159.192.0/24 ... and
/// engage.cloudflareclient.com) are blocked by IP over UDP and TCP, so WARP sits at
/// "Connecting" forever. Some addresses in 188.114.96.0/22 are not blocked, and WARP
/// connects over WireGuard when forced to one of them with `warp-cli tunnel endpoint set`.
/// (MASQUE did not connect there.) `findEndpoint` tries candidates until one connects.
enum Warp {
    /// Looked up each time: WARP can be installed (from the panel) while Splitwire runs.
    static var cli: String? {
        ["/usr/local/bin/warp-cli", "/opt/homebrew/bin/warp-cli"].first { FileManager.default.isExecutableFile(atPath: $0) }
    }

    static var installed: Bool { cli != nil }

    /// Cloudflare's direct link to the current WARP release for macOS (a .pkg).
    static let downloadURL = URL(string: "https://downloads.cloudflareclient.com/v1/download/macos/ga")!
    /// The signer `pkgutil --check-signature` prints for Cloudflare's package (team ID included).
    static let pkgSigner = "Developer ID Installer: Cloudflare Inc. (68WVV388M8)"
    /// The package at `path` has a valid Developer ID signature from Cloudflare's team.
    static func signedByCloudflare(pkg path: String) -> Bool {
        let sig = run("/usr/sbin/pkgutil", ["--check-signature", path])
        let ok = sig.status == 0
            && sig.out.contains("Status: signed by a developer certificate issued by Apple")
            && sig.out.contains(pkgSigner)
        if !ok { Log.write("WARP download: not a package signed by Cloudflare (pkgutil: \(sig.out.prefix(300)))") }
        return ok
    }

    /// Where "Get Cloudflare WARP" keeps the installer it downloaded.
    static var cachedInstaller: URL {
        let fm = FileManager.default
        return (fm.urls(for: .cachesDirectory, in: .userDomainMask).first ?? fm.temporaryDirectory)
            .appendingPathComponent(Bundle.main.bundleIdentifier ?? "io.github.arpanz.splitwire", isDirectory: true)
            .appendingPathComponent("Cloudflare_WARP.pkg")
    }

    /// Cloudflare's WARP app, for "Open WARP".
    static let appPath = "/Applications/Cloudflare WARP.app"
    static let appBundleID = "com.cloudflare.1dot1dot1dot1.macos"

    /// Seconds each try waits for "Connected" (the first try and each address in the search).
    /// 18: on a blocking campus network a round trip takes about 1.3 s, and a working address
    /// can need most of that wait before WARP says "Connected".
    static let tryTimeout = 18
    /// Seconds each try takes on top of `tryTimeout` (disconnect, endpoint set, connect and the
    /// status reads), for the time estimates. Tune it from the "try took" lines in the log.
    static let tryOverhead = 4
    /// Most addresses one search tries.
    static let maxTries = 16
    /// Addresses one search tries: `maxTries`, or fewer if there aren't that many.
    static var searchTries: Int { min(maxTries, candidates.count) }

    /// Known-good first (worked here on 2026-11-30), then other WireGuard ports Cloudflare serves.
    static let candidates: [String] = {
        var list = ["188.114.97.1:854", "188.114.98.1:500"]
        let ips = ["188.114.97.1", "188.114.98.1", "188.114.99.1", "188.114.96.1"]
        let ports = [854, 500, 2408, 1701, 4500, 880, 894, 908, 939, 987, 1018, 1074, 2371, 3138, 4177, 5279, 7103, 8742]
        for port in ports { for ip in ips where !list.contains("\(ip):\(port)") { list.append("\(ip):\(port)") } }
        return list
    }()

    @discardableResult
    static func cmd(_ args: [String]) -> (status: Int32, out: String) {
        guard let cli else { return (-1, "warp-cli not found") }
        return run(cli, args)
    }

    /// "Connected", "Disconnected", "Connecting", ... (nil if warp-cli is missing or not answering).
    static func status() -> String? { statusAndReason()?.status }

    /// The status and its "reason" ("Manual", ...). nil if warp-cli is missing or not answering.
    static func statusAndReason() -> (status: String, reason: String?)? {
        let r = cmd(["-j", "status"])
        return parseStatus(exit: r.status, out: r.out)
    }

    /// `warp-cli -j status` output to (status, reason). A WARP whose setup isn't done may not
    /// print JSON at all; when its words mention the registration, that is kept as the reason so
    /// the panel can say "Finish WARP's setup first" (not "WARP isn't responding").
    static func parseStatus(exit: Int32, out: String) -> (status: String, reason: String?)? {
        if exit == 0, let start = out.firstIndex(of: "{"), let end = out.lastIndex(of: "}"), start < end,
           let obj = try? JSONSerialization.jsonObject(with: Data(out[start...end].utf8)) as? [String: Any],
           let st = obj["status"] as? String {
            let reason: String?
            switch obj["reason"] {
            case let r as String: reason = r
            case let r?: reason = "\(r)"
            case nil: reason = nil
            }
            return (st, reason)
        }
        let words = out.split(whereSeparator: \.isWhitespace).joined(separator: " ")
        if words.range(of: "registration", options: .caseInsensitive) != nil {
            return ("Unregistered", String(words.prefix(160)))
        }
        return nil
    }

    /// WARP's first-time setup (its terms) isn't done: the status isn't one of the usual three
    /// and mentions the registration. Unverified on a fresh install; a miss only means the
    /// refusal after a click says it instead.
    static func needsSetup(status: String?, reason: String?) -> Bool {
        guard let status, !["Connected", "Connecting", "Disconnected"].contains(status) else { return false }
        return "\(status) \(reason ?? "")".range(of: "registration", options: .caseInsensitive) != nil
    }

    static func endpointOverride() -> String? { endpointOverride(in: cmd(["settings"]).out) }

    /// The "Override WARP endpoint:" of `warp-cli settings`.
    static func endpointOverride(in settings: String) -> String? {
        for line in settings.split(separator: "\n") where line.contains("Override WARP endpoint:") {
            let v = line.components(separatedBy: "Override WARP endpoint:").last?.trimmingCharacters(in: .whitespaces) ?? ""
            return v.isEmpty ? nil : v
        }
        return nil
    }

    /// The "Mode:" of `warp-cli settings`: "Warp", "WarpWithDnsOverHttps", "DnsOverHttps",
    /// "WarpProxy on port 40000", "TunnelOnly"... (not the "Exclude mode" list header).
    static func mode(in settings: String) -> String? {
        guard let line = settings.components(separatedBy: .newlines).first(where: { $0.contains("Mode:") && !$0.contains("mode:") }),
              let value = line.components(separatedBy: "Mode:").dropFirst().first?.trimmingCharacters(in: .whitespaces),
              !value.isEmpty else { return nil }
        return value
    }

    /// Whether the mode carries all traffic through WARP: not the DNS-only modes or the local
    /// proxy mode. nil when the mode is unknown.
    static func fullTunnel(_ mode: String?) -> Bool? {
        guard let m = mode else { return nil }
        return (m.hasPrefix("Warp") && !m.hasPrefix("WarpProxy")) || m.hasPrefix("TunnelOnly")
    }

    /// The endpoint override and the mode, from one `warp-cli settings`.
    static func settingsInfo() -> (endpoint: String?, mode: String?) {
        let out = cmd(["settings"]).out
        return (endpointOverride(in: out), mode(in: out))
    }

    // MARK: The registration's key
    //
    // A WARP registration made while MASQUE was the default (new installs since late 2025) holds
    // an ECDSA P-256 key, which only MASQUE uses. Set to WireGuard, such a WARP still dials MASQUE,
    // and on a network that only lets WireGuard through it never connects (seen 2026-12-01 on
    // Windows, WARP 2026.9.3927). `warp-cli tunnel rotate-keys` with the protocol on WireGuard gets
    // it a WireGuard (Curve25519) key, but that needs Cloudflare's API, which such networks often block.

    enum KeyKind: Equatable {
        /// 32-byte Curve25519 key, printed as 64 hex digits.
        case wireGuard
        /// DER-encoded ECDSA P-256 public key ("3059301306072a8648ce3d0201…").
        case masque
    }

    /// The kind of the "Public key:" in `warp-cli registration show`; nil when missing or unfamiliar.
    static func keyKind(in out: String) -> KeyKind? {
        guard let line = out.components(separatedBy: .newlines).first(where: { $0.lowercased().contains("public key:") }),
              let range = line.range(of: "public key:", options: .caseInsensitive) else { return nil }
        let key = line[range.upperBound...].trimmingCharacters(in: .whitespaces)
        guard !key.isEmpty, key.allSatisfy({ $0.isASCII && $0.isHexDigit }) else { return nil }
        if key.count == 64 { return .wireGuard }
        // Only an exact P-256 key counts as MASQUE: that verdict disconnects and re-keys WARP, so
        // an unfamiliar format must not trigger it.
        if key.count == 182, key.lowercased().hasPrefix("3059301306072a8648ce3d020106082a8648ce3d030107034200") { return .masque }
        return nil
    }

    static func keyKind() -> KeyKind? {
        let r = cmd(["registration", "show"])
        return r.status == 0 ? keyKind(in: r.out) : nil
    }

    /// The "WARP tunnel protocol:" of `warp-cli settings`: "WireGuard", "MASQUE".
    static var protocolName: String? {
        for line in cmd(["settings"]).out.components(separatedBy: .newlines) where line.contains("WARP tunnel protocol:") {
            let value = line.components(separatedBy: "WARP tunnel protocol:").last?.trimmingCharacters(in: .whitespaces) ?? ""
            return value.isEmpty ? nil : value
        }
        return nil
    }

    /// True if `warp-cli settings` says the tunnel protocol is WireGuard.
    static var protocolIsWireGuard: Bool {
        protocolName?.caseInsensitiveCompare("WireGuard") == .orderedSame
    }

    /// What `ensureWireGuardKey` did.
    enum KeyStep: Equatable {
        /// No MASQUE key, the key can't be read, or WARP refused WireGuard (a managed profile).
        case notNeeded
        /// WARP has a WireGuard key now.
        case rekeyed
        /// WARP kept its MASQUE key: Cloudflare's API can't be reached here. Why, for the log
        /// and "Technical details".
        case failed(detail: String)
    }

    /// Makes sure WARP has a WireGuard key, re-keying (protocol set to WireGuard first) if it has
    /// a MASQUE one. Leaves WARP disconnected when it re-keys. Only ever called when WARP is
    /// (about to be) set to WireGuard, where a MASQUE key is the broken state.
    static func ensureWireGuardKey(progress: (WarpActivity) -> Void) -> KeyStep {
        guard keyKind() == .masque else { return .notNeeded }
        Log.write("WARP's key is for MASQUE; getting a WireGuard key")
        progress(.finishingSetup)
        cmd(["disconnect"])
        let set = cmd(["tunnel", "protocol", "set", "WireGuard"])
        if set.status != 0 { Log.write("warp-cli tunnel protocol set WireGuard failed: \(set.out.trimmingCharacters(in: .whitespacesAndNewlines))") }
        guard protocolIsWireGuard else {
            Log.write("WARP did not switch to WireGuard; not re-keying")
            return .notNeeded
        }
        // Its exit status isn't trusted: the key itself says whether it worked (read a few
        // times, in case the new key takes a moment to show).
        let r = cmd(["tunnel", "rotate-keys"])
        var kind = keyKind()
        for _ in 0..<4 where kind == .masque {
            usleep(500_000)
            kind = keyKind()
        }
        if kind != .masque {
            Log.write("WARP re-keyed; its key now reads \(kind.map { "\($0)" } ?? "unknown")")
            return .rekeyed
        }
        var why = r.out.split(whereSeparator: \.isWhitespace).joined(separator: " ")
        if why.hasPrefix("Error:") { why = String(why.dropFirst(6)) }
        why = why.trimmingCharacters(in: .whitespaces)
        while why.hasSuffix(".") { why.removeLast() }
        if r.status == 0 || why.isEmpty { why = r.status == 0 ? "WARP kept its MASQUE key" : "warp-cli exit status \(r.status)" }
        if why.count > 120 { why = why.prefix(117) + "…" }
        Log.write("WARP could not get a WireGuard key: \(r.out.trimmingCharacters(in: .whitespacesAndNewlines)) (exit \(r.status))")
        return .failed(detail: "WARP's key only works with MASQUE; warp-cli tunnel rotate-keys: \(why)")
    }

    /// Why the hotspot card (`needsHotspot`) no longer applies, or nil to keep it: the key now
    /// reads as WireGuard, the protocol isn't WireGuard any more (the user reset it), or WARP has
    /// a new registration. A key that can't be read keeps it.
    static func hotspotSettled(key: KeyKind?, protocolName: String?, deviceID: String?, savedDeviceID: String?) -> String? {
        if key == .wireGuard { return "its key is a WireGuard key now" }
        if let p = protocolName, p.caseInsensitiveCompare("WireGuard") != .orderedSame { return "its protocol is \(p) now" }
        if let id = deviceID, let saved = savedDeviceID, id != saved { return "it has a new registration" }
        return nil
    }

    // MARK: The WireGuard key at setup
    //
    // Re-keying needs Cloudflare's API, which a network that blocks WARP often blocks too. A fresh
    // WARP is registered on a network that reaches Cloudflare (registration needs the API as
    // well), so the first time Splitwire sees it connected is the moment to get it a WireGuard
    // key: later, on the blocked network, it would need another trip to a hotspot.
    //
    // Only for a free WARP whose protocol is still Cloudflare's default (not one the user chose
    // with warp-cli, nor a Zero Trust one), at most `setupTries` times per registration. The
    // protocol has to stay WireGuard afterwards: on MASQUE, WARP replaces the key with a P-256
    // one by itself (seen 2026-12-01: a 64-hex key became `3059…` after `protocol reset` +
    // connect). If WireGuard then can't connect where MASQUE did, the controller puts MASQUE
    // back (`undoSetupRekey`).

    private static let setupTries = 3
    /// Device ID -> tries so far; `settled` once done for good.
    private static let keyedDefaultsKey = "warpKeyedRegistrations"
    private static let settled = 1_000

    /// The "Device ID:" of `warp-cli registration show`.
    static func deviceID(in out: String) -> String? {
        guard let line = out.components(separatedBy: .newlines).first(where: { $0.lowercased().contains("device id:") }),
              let range = line.range(of: "device id:", options: .caseInsensitive) else { return nil }
        let id = line[range.upperBound...].trimmingCharacters(in: .whitespaces)
        return id.isEmpty ? nil : id
    }

    /// `warp-cli registration show` says "Account type: Free".
    static func isFreeAccount(_ out: String) -> Bool {
        out.components(separatedBy: .newlines).contains { line in
            guard let r = line.range(of: "account type:", options: .caseInsensitive) else { return false }
            return line[r.upperBound...].trimmingCharacters(in: .whitespaces).caseInsensitiveCompare("free") == .orderedSame
        }
    }

    /// The protocol line of `warp-cli settings` shows a value someone chose ("(user set)",
    /// "(consumer overrides)"), not Cloudflare's default.
    static func protocolChosen(_ settings: String) -> Bool {
        guard let line = settings.components(separatedBy: .newlines).first(where: { $0.contains("WARP tunnel protocol:") }) else { return false }
        let l = line.trimmingCharacters(in: .whitespaces).lowercased()
        return l.hasPrefix("(user set)") || l.hasPrefix("(consumer overrides)")
    }

    private static func keyedTries(_ id: String) -> Int {
        (UserDefaults.standard.dictionary(forKey: keyedDefaultsKey) as? [String: Int])?[id] ?? 0
    }

    private static func setKeyedTries(_ id: String, _ n: Int) {
        var all = (UserDefaults.standard.dictionary(forKey: keyedDefaultsKey) as? [String: Int]) ?? [:]
        all[id] = n
        UserDefaults.standard.set(all, forKey: keyedDefaultsKey)
    }

    /// With WARP connected: the device ID if this is a free WARP on Cloudflare's default
    /// protocol with a MASQUE key, and Splitwire may still try to get it a WireGuard key. nil
    /// otherwise (also when it can't tell).
    static func setupRekeyNeeded() -> String? {
        let r = cmd(["registration", "show"])
        guard r.status == 0, isFreeAccount(r.out), keyKind(in: r.out) == .masque, let id = deviceID(in: r.out) else { return nil }
        let settings = cmd(["settings"]).out
        if protocolChosen(settings), !protocolIsWireGuard { return nil } // MASQUE chosen on purpose: leave it
        return keyedTries(id) < setupTries ? id : nil
    }

    /// Gets the registration `id` a WireGuard key now (protocol set to WireGuard). The protocol it
    /// had if it re-keyed, for `undoSetupRekey`; nil if not, and then the protocol is as it was.
    /// Leaves WARP disconnected (unless there was nothing to do).
    static func setupRekey(_ id: String, progress: (WarpActivity) -> Void) -> String? {
        let tries = keyedTries(id)
        setKeyedTries(id, tries + 1) // first: a failure isn't retried forever
        // The key was a MASQUE one, so MASQUE is what to go back to if the setting can't be read.
        let before = protocolName ?? "MASQUE"
        if case .failed = ensureWireGuardKey(progress: progress) {
            restoreProtocol(before)
            Log.write("WARP keeps its MASQUE key for now (protocol back to \(before))")
            return nil
        }
        // Re-keyed, or nothing to do / WireGuard refused (managed): settled either way.
        setKeyedTries(id, settled)
        return keyKind() == .masque ? nil : before
    }

    /// Back to the protocol WARP had before `setupRekey`: Cloudflare's default (`reset`, so it
    /// isn't then taken for a choice the user made), or WireGuard as it was.
    private static func restoreProtocol(_ before: String) {
        if before.caseInsensitiveCompare("WireGuard") != .orderedSame { cmd(["tunnel", "protocol", "reset"]) }
    }

    /// WireGuard didn't connect after `setupRekey` where MASQUE had: back to the protocol it had
    /// (`before`), with a key for it (Cloudflare was reachable a moment ago). Nothing to undo if
    /// it was on WireGuard already. Leaves WARP disconnected.
    static func undoSetupRekey(_ before: String) {
        guard before.caseInsensitiveCompare("WireGuard") != .orderedSame else { return }
        Log.write("WARP: WireGuard doesn't get through here; back to Cloudflare's default protocol")
        cmd(["disconnect"])
        restoreProtocol(before)
        // A fixed endpoint only answers WireGuard: on MASQUE it would never connect anywhere.
        cmd(["tunnel", "endpoint", "reset"])
        cmd(["tunnel", "rotate-keys"])
        Log.write("WARP's key after going back: \(keyKind().map { "\($0)" } ?? "unknown")")
    }

    /// How a WARP job ended, when it didn't end connected.
    enum Failure: Error, Equatable {
        /// The search tried `tried` addresses and none connected.
        case noEndpoint(tried: Int)
        /// warp-cli refused to connect; its own words (empty if it said nothing).
        case refused(String)
        /// WARP has a MASQUE key and couldn't get another here: the hotspot card.
        case noKey(String)
        /// WARP didn't come back on after the setup step.
        case reconnectFailed
        /// WARP didn't come back on when reconnected for a faster route.
        case routeFailed

        /// What the card shows; nil for `noKey`, which is the hotspot card (`needsHotspot`).
        var problem: WarpProblem? {
            switch self {
            case .noEndpoint(let n): return .noAddress(tried: n)
            case .refused(let out): return Warp.classifyRefusal(out)
            case .noKey: return nil
            case .reconnectFailed: return .reconnectFailed
            case .routeFailed: return .routeFailed
            }
        }
    }

    /// A refusal that mentions WARP's registration or terms means its setup isn't done;
    /// anything else is a plain refusal. Either way its words only go under "Technical details".
    static func classifyRefusal(_ out: String) -> WarpProblem {
        let why = out.split(whereSeparator: \.isWhitespace).joined(separator: " ")
        if why.isEmpty { return .refused(detail: nil) }
        if why.range(of: "registration", options: .caseInsensitive) != nil
            || why.range(of: "terms", options: .caseInsensitive) != nil {
            return .notSetUp(detail: why)
        }
        return .refused(detail: why)
    }

    /// Asks WARP to connect. nil if it accepted.
    static func connect() -> Failure? {
        let r = cmd(["connect"])
        guard r.status != 0 else { return nil }
        return refused(r.out)
    }

    private static func refused(_ out: String) -> Failure {
        let why = out.trimmingCharacters(in: .whitespacesAndNewlines)
        Log.write("warp-cli connect failed: \(why.isEmpty ? "(no output)" : why)")
        return .refused(why)
    }
    static func disconnect() { cmd(["disconnect"]) }

    /// Whether this Mac has an IPv4 route to WARP's addresses (a hotspot on an IPv6-only mobile
    /// network has none). Connects a UDP socket, which sends nothing. Only "network unreachable"
    /// (or "no route to host") counts as no route; anything inconclusive counts as a route.
    static func hasIPv4Route(to ip: String = "188.114.97.1", port: UInt16 = 854) -> Bool {
        let fd = socket(AF_INET, SOCK_DGRAM, IPPROTO_UDP)
        guard fd >= 0 else { return true }
        defer { close(fd) }
        var addr = sockaddr_in()
        addr.sin_len = UInt8(MemoryLayout<sockaddr_in>.size)
        addr.sin_family = sa_family_t(AF_INET)
        addr.sin_port = port.bigEndian
        guard inet_pton(AF_INET, ip, &addr.sin_addr) == 1 else { return true }
        let r = withUnsafePointer(to: &addr) {
            $0.withMemoryRebound(to: sockaddr.self, capacity: 1) { Darwin.connect(fd, $0, socklen_t(MemoryLayout<sockaddr_in>.size)) }
        }
        if r == 0 { return true }
        let e = errno
        return e != ENETUNREACH && e != EHOSTUNREACH
    }

    /// Waits up to `seconds` for "Connected". Bound by the clock, not a count of reads: each
    /// status read itself takes time.
    static func waitConnected(_ seconds: Int) -> Bool {
        let deadline = Date().addingTimeInterval(TimeInterval(seconds))
        while Date() < deadline {
            usleep(500_000)
            if status() == "Connected" { return true }
        }
        // One last look: a connection that came up while the last status was being read counts
        // (else the caller tears down a tunnel that just worked).
        return status() == "Connected"
    }

    // MARK: The route WARP lands on
    //
    // On the network this was built on, WARP's traffic takes one of two routes: Cloudflare in
    // Singapore (about 85 ms round trips) or in Marseille (about 140 ms, and much further from
    // Asian game and web servers). The upstream picks the link from the packets' addresses and
    // ports, so the route is fixed for one local port and endpoint. WARP keeps its local port
    // across reconnects to the same endpoint, so a plain reconnect lands on the same route; a
    // change to the endpoint setting gets it a new port (measured 2026-12-03). So after
    // connecting, Splitwire times the tunnel, and while the route is slower than one it has seen,
    // switches the endpoint away and back and reconnects (`reroll`). The user's endpoint stays.
    // Same rules as `settle_route` in windows/core/src/warp.rs.

    /// The tunnel's round trip (the fastest of a few TCP connects to Cloudflare's edge through
    /// it: WARP answers TCP at the Cloudflare city it exits in) and that city's code ("SIN").
    struct Route: Equatable {
        let ms: Int
        let colo: String?
        var text: String { "\(ms) ms via \(colo ?? "an unknown city")" }
    }

    /// Connects WARP makes at most to find a fast route (the first included).
    static let routeTries = 8
    /// Connects before a route can be kept while only one city is known: three alike say a little
    /// (all slow 1 time in 8 where two routes are equally likely), two say less.
    static let routeSamples = 3
    /// A route this fast is kept at once: the nearest Cloudflare city, nothing to gain.
    static let nearMS = 50
    /// No reconnect starts after this, so the switch isn't held for minutes where connects are slow.
    static let routeBudget: TimeInterval = 60
    /// How long the cities seen are remembered: a fresh draw knows at once whether it landed on
    /// the fast one.
    static let routeMemory: TimeInterval = 24 * 3600
    private static let routesDefaultsKey = "warpRoutes"
    private static let routesSavedDefaultsKey = "warpRoutesSaved"

    /// The city in a Cloudflare reply: the suffix of its "CF-RAY: a644195988a3dc97-SIN" header
    /// (plain HTTP to 1.1.1.1 gets a redirect, which carries one too), else a "colo=" line.
    static func colo(in reply: String) -> String? {
        let lines = reply.components(separatedBy: .newlines)
        var found: String?
        for l in lines {
            guard let colon = l.firstIndex(of: ":") else { continue }
            guard l[..<colon].trimmingCharacters(in: .whitespaces).caseInsensitiveCompare("cf-ray") == .orderedSame else { continue }
            let value = l[l.index(after: colon)...].trimmingCharacters(in: .whitespaces)
            if let dash = value.lastIndex(of: "-") { found = String(value[value.index(after: dash)...]) }
            break
        }
        if found == nil {
            found = lines.first(where: { $0.hasPrefix("colo=") }).map { String($0.dropFirst(5)).trimmingCharacters(in: .whitespaces) }
        }
        guard let c = found, !c.isEmpty, c.count <= 5, c.allSatisfy({ $0.isASCII && ($0.isLetter || $0.isNumber) }) else { return nil }
        return c
    }

    /// As good as the best route seen: within 15 % (and 10 ms, for noise) of its round trip.
    static func asGood(_ ms: Int, _ best: Int) -> Bool { ms <= best * 115 / 100 + 10 }

    /// The cities seen, each with its fastest round trip (one timing can be noisy: a route
    /// measured 84 ms on one connect and 177 ms on another), from this run and remembered ones.
    struct Seen: Equatable {
        var cities: [String: Int] = [:]
        /// The fastest timing with no city known.
        var unknown: Int?
        /// Cities seen in this run (the others are remembered).
        var here: Set<String> = []

        mutating func add(_ r: Route) {
            guard let c = r.colo else { unknown = min(unknown ?? r.ms, r.ms); return }
            cities[c] = min(cities[c] ?? r.ms, r.ms)
            here.insert(c)
        }

        var best: Int? { (Array(cities.values) + (unknown.map { [$0] } ?? [])).min() }

        /// How fast `r`'s route is: its city's best, or its own timing if the city is unknown.
        func speed(_ r: Route) -> Int { r.colo.flatMap { cities[$0] } ?? r.ms }

        /// Forget remembered cities this run never reached: another network, or routes gone.
        mutating func dropUnreached() { cities = cities.filter { here.contains($0.key) } }

        /// The remembered cities, unless saved more than `routeMemory` ago (or in the future).
        static func remembered(_ cities: [String: Int]?, saved: Date?, now: Date = Date()) -> Seen {
            guard let cities, let saved, saved <= now, now.timeIntervalSince(saved) <= Warp.routeMemory else { return Seen() }
            return Seen(cities: cities.filter { k, _ in !k.isEmpty && k.count <= 5 && k.allSatisfy { $0.isASCII && ($0.isLetter || $0.isNumber) } })
        }
    }

    /// Keep the route of connect `i` (1-based), `r`, already added to `seen`? When its city is
    /// as good as the best seen, and either two cities are known (so it is the faster one) or
    /// this is the `routeSamples`th connect. With no city known: when it is a fifth faster than
    /// every timing before (`bestBefore`), or from that connect on, as good as the best.
    static func keepRoute(_ i: Int, _ r: Route, seen: Seen, bestBefore: Int?) -> Bool {
        let good = asGood(seen.speed(r), seen.best ?? r.ms)
        if r.colo == nil {
            return bestBefore.map { r.ms * 100 <= $0 * 80 } == true || (i >= routeSamples && good)
        }
        return good && (seen.cities.count >= 2 || i >= routeSamples)
    }

    /// A TCP connection to `ip:port`, or nil if it doesn't come up within `timeout` seconds.
    private static func tcpConnect(_ ip: String, _ port: UInt16, timeout: Int32) -> Int32? {
        let fd = socket(AF_INET, SOCK_STREAM, IPPROTO_TCP)
        guard fd >= 0 else { return nil }
        var addr = sockaddr_in()
        addr.sin_len = UInt8(MemoryLayout<sockaddr_in>.size)
        addr.sin_family = sa_family_t(AF_INET)
        addr.sin_port = port.bigEndian
        guard inet_pton(AF_INET, ip, &addr.sin_addr) == 1 else { close(fd); return nil }
        let flags = fcntl(fd, F_GETFL)
        _ = fcntl(fd, F_SETFL, flags | O_NONBLOCK)
        let r = withUnsafePointer(to: &addr) {
            $0.withMemoryRebound(to: sockaddr.self, capacity: 1) { Darwin.connect(fd, $0, socklen_t(MemoryLayout<sockaddr_in>.size)) }
        }
        if r != 0 {
            guard errno == EINPROGRESS else { close(fd); return nil }
            var p = pollfd(fd: fd, events: Int16(POLLOUT), revents: 0)
            var err: Int32 = 0
            var len = socklen_t(MemoryLayout<Int32>.size)
            guard poll(&p, 1, timeout * 1000) == 1,
                  getsockopt(fd, SOL_SOCKET, SO_ERROR, &err, &len) == 0, err == 0 else { close(fd); return nil }
        }
        _ = fcntl(fd, F_SETFL, flags)
        return fd
    }

    /// Sends a plain GET to Cloudflare on `fd` and returns the reply's headers (what arrived
    /// within 3 s).
    private static func cloudflareReply(_ fd: Int32) -> String {
        let req = Array("GET /cdn-cgi/trace HTTP/1.1\r\nHost: 1.1.1.1\r\nConnection: close\r\n\r\n".utf8)
        guard req.withUnsafeBytes({ write(fd, $0.baseAddress, $0.count) }) == req.count else { return "" }
        var reply = [UInt8]()
        var buf = [UInt8](repeating: 0, count: 2048)
        let deadline = Date().addingTimeInterval(3)
        while reply.count < 8192 {
            let left = Int32(max(0, deadline.timeIntervalSinceNow) * 1000)
            var p = pollfd(fd: fd, events: Int16(POLLIN), revents: 0)
            guard left > 0, poll(&p, 1, left) == 1 else { break }
            let n = buf.withUnsafeMutableBytes { read(fd, $0.baseAddress, $0.count) }
            guard n > 0 else { break }
            reply.append(contentsOf: buf[0..<n])
            if String(decoding: reply, as: UTF8.self).contains("\r\n\r\n") { break } // the headers are in
        }
        return String(decoding: reply, as: UTF8.self)
    }

    /// Times the route WARP is on now: nil if Cloudflare's edge can't be reached through it.
    static func measureRoute() -> Route? {
        var best: TimeInterval?
        var colo: String?
        // The first connects after WARP comes up are often slow (up to about 1 s): a moment to
        // settle, then the fastest of six counts.
        usleep(500_000)
        for i in 0..<6 {
            let started = Date()
            guard let fd = tcpConnect("1.1.1.1", 80, timeout: 3) else { continue }
            let took = Date().timeIntervalSince(started)
            best = min(best ?? took, took)
            if i == 5 || (colo == nil && i >= 1) { colo = Warp.colo(in: cloudflareReply(fd)) ?? colo }
            close(fd)
        }
        return best.map { Route(ms: Int(($0 * 1000).rounded()), colo: colo) }
    }

    /// Reconnects WARP on a new route: off, the endpoint setting changed to another candidate
    /// and straight back to `endpoint` (WARP then takes a new local port), on. nil if WARP
    /// refused to connect, or its endpoint didn't go back (then it stays off: not left on an
    /// address the user didn't choose); else whether it connected.
    private static func reroll(_ endpoint: String) -> Bool? {
        cmd(["disconnect"])
        cmd(["tunnel", "endpoint", "set", candidates.first(where: { $0 != endpoint }) ?? candidates[0]])
        var back: String?
        for _ in 0..<2 where back != endpoint {
            cmd(["tunnel", "endpoint", "set", endpoint])
            back = endpointOverride()
        }
        guard back == endpoint else {
            Log.write("WARP route: the endpoint reads \(back ?? "none") after putting back \(endpoint)")
            return nil
        }
        if connect() != nil { return nil }
        return waitConnected(30)
    }

    /// Draws after which a remembered city never reached counts as gone (another network): with
    /// two routes equally likely, a city still there is missed 1 time in 32.
    static let forgetAfter = 5

    /// Forget the remembered cities a run of `draws` connects never reached? Not on a run cut
    /// short (by `routeBudget`, on a network where connects are slow).
    static func forgetUnreached(draws: Int) -> Bool { draws >= forgetAfter }

    /// WARP is connected: unless it isn't carrying all traffic, its route is near (`nearMS`) or
    /// `keepRoute` takes it, reroll and look again, at most `routeTries` connects and
    /// `routeBudget` in all. The cities seen are remembered for the next time. `progress(i, n)`
    /// before each reconnect. nil when WARP ends connected, else `.routeFailed`.
    static func settleRoute(progress: (Int, Int) -> Void) -> Failure? {
        let info = settingsInfo()
        guard status() == "Connected", fullTunnel(info.mode) == true else { return nil }
        // Rerolling sets the endpoint, so only where it is already set (by the search: a network
        // that blocks WARP's own addresses). On WARP's own addresses (an open network, often over
        // MASQUE) the route is left as it is.
        guard let endpoint = info.endpoint else { return nil }
        guard var now = measureRoute() else {
            Log.write("WARP route: Cloudflare's edge didn't answer through the tunnel; not measured")
            return nil
        }
        if now.ms <= nearMS {
            Log.write("WARP route: \(now.text) (near; keeping it)")
            return nil
        }
        let defaults = UserDefaults.standard
        var seen = Seen.remembered(defaults.dictionary(forKey: routesDefaultsKey) as? [String: Int],
                                   saved: defaults.object(forKey: routesSavedDefaultsKey) as? Date)
        if !seen.cities.isEmpty {
            Log.write("WARP route: remembered " + seen.cities.sorted { $0.value < $1.value }.map { "\($0.key) \($0.value) ms" }.joined(separator: ", "))
        }
        let started = Date()
        var kept = false
        var i = 1
        while true {
            let before = seen.best
            seen.add(now)
            kept = keepRoute(i, now, seen: seen, bestBefore: before)
            let slower = !asGood(seen.speed(now), seen.best ?? now.ms)
            Log.write("WARP route: \(now.text) (connect \(i) of \(routeTries))" +
                (kept ? "; keeping it" : slower ? "; slower than one seen, trying again" : "; trying another"))
            if kept || i == routeTries { break }
            if Date().timeIntervalSince(started) > routeBudget {
                Log.write("WARP route: out of time after \(i) connects")
                break
            }
            i += 1
            progress(i, routeTries)
            // It was connected a moment ago: a reconnect that doesn't come up gets a second go
            // rather than leaving WARP off.
            var up = false
            for _ in 0..<2 where !up {
                guard let connected = reroll(endpoint) else { return .routeFailed }
                up = connected
                if !up { Log.write("WARP route: reconnect \(i) did not come up; once more") }
            }
            guard up else { return .routeFailed }
            guard let r = measureRoute() else {
                Log.write("WARP route: not measured on connect \(i); keeping it")
                return nil
            }
            now = r
        }
        if !kept {
            Log.write("WARP route: keeping \(now.text) without a faster one")
            if forgetUnreached(draws: i) { seen.dropUnreached() }
        }
        defaults.set(seen.cities, forKey: routesDefaultsKey)
        defaults.set(Date(), forKey: routesSavedDefaultsKey)
        return nil
    }

    /// Tries each candidate endpoint over WireGuard until WARP connects. Leaves WARP connected
    /// on the winner. If none works, disconnects and puts back the override it started with (an
    /// endpoint that worked before), or removes the override if there was none.
    /// `progress(i, n)` is called (on the calling thread) before each attempt. Runs for minutes at worst.
    static func findEndpoint(maxTries: Int = Warp.maxTries, progress: (Int, Int) -> Void) -> Result<String, Failure> {
        // Put back afterwards if nothing better is found: an endpoint that worked before may just
        // have been slow this time, and without it the next connect starts on WARP's own
        // addresses, which a network like this blocks.
        let prior = endpointOverride()
        cmd(["tunnel", "protocol", "set", "WireGuard"])
        let list = Array(candidates.prefix(maxTries))
        var tried = 0
        var refusal: Failure?
        for (i, ep) in list.enumerated() {
            progress(i + 1, list.count)
            tried = i + 1
            let tryStarted = Date()
            Log.write("WARP: trying \(ep) (\(i + 1) of \(list.count))")
            cmd(["disconnect"])
            cmd(["tunnel", "endpoint", "set", ep])
            let r = cmd(["connect"])
            if r.status != 0 {
                // WARP itself refused (not set up, or another problem): no endpoint will help.
                refusal = refused(r.out)
                break
            }
            let started = Date()
            if waitConnected(tryTimeout) {
                Log.write("WARP connected via \(ep) after \(String(format: "%.1f", Date().timeIntervalSince(started))) s (try took \(String(format: "%.1f", Date().timeIntervalSince(tryStarted))) s)")
                return .success(ep)
            }
            Log.write("WARP endpoint \(ep) did not connect (try took \(String(format: "%.1f", Date().timeIntervalSince(tryStarted))) s)")
        }
        cmd(["disconnect"])
        if let prior, !prior.isEmpty {
            Log.write("WARP endpoint search found nothing new; keeping \(prior)")
            cmd(["tunnel", "endpoint", "set", prior])
        } else {
            cmd(["tunnel", "endpoint", "reset"])
        }
        return .failure(refusal ?? .noEndpoint(tried: tried))
    }
}
