// External probe for Rune Explorer vs Finder: one measurement per invocation, one JSON object on
// stdout. Both apps are measured the same way, from outside their processes:
//
// - "Visible" means the app's Accessibility tree shows it: a window titled with the folder's name
//   whose first visible list row names an entry of that folder. "Loaded" means the item count the
//   app exposes equals the expected count (Finder: the list outline's AXRows count; Rune Explorer:
//   the count text in its title bar). Polled every ~1 ms on the mach clock.
// - Scroll and arrow-key runs post the same CGEvents through the HID tap and time the window's
//   changed frames as ScreenCaptureKit delivers them (SCStreamFrameInfo.displayTime).
//
// Usage (see scripts/bench-finder.sh, which drives it):
//   probe navigate <finder|rune> <parent> <child> <expected-count> <names-file>
//   probe open     <finder|rune> <dir> <expected-count> <names-file>
//   probe relaunch-finder <dir> <expected-count> <names-file>
//   probe input    <finder|rune> <dir> <expected-count> <arrows|scroll-phased|scroll-phaseless|scroll-phaseless-continuous>
//   probe copy     <finder|rune> <dir> <expected-count> <sources-file>
//   probe prepare-finder <dir> <expected-count>
// Every measured run checks the window is 960x620 at (100,100); otherwise it prints the run with
// "aborted" set and exits 3.
// The Rune Explorer bundle comes from RUNE_EXPLORER_APP (an .app wrapping the release binary).

import AppKit
import ApplicationServices
import CoreMedia
import ScreenCaptureKit

// MARK: clock

var timebase = mach_timebase_info_data_t()
mach_timebase_info(&timebase)
func ms(_ ticks: UInt64) -> Double { Double(ticks) * Double(timebase.numer) / Double(timebase.denom) / 1e6 }
func ticks(ms value: Double) -> UInt64 { UInt64(value * 1e6 * Double(timebase.denom) / Double(timebase.numer)) }
func now() -> UInt64 { mach_absolute_time() }
func since(_ t0: UInt64) -> Double { ms(now() - t0) }

/// Sleeps while letting completion handlers and stream callbacks run.
func spin(_ milliseconds: Double) {
    RunLoop.current.run(until: Date(timeIntervalSinceNow: milliseconds / 1000))
}

func fail(_ message: String) -> Never {
    FileHandle.standardError.write((message + "\n").data(using: .utf8)!)
    print(json(["error": message]))
    exit(1)
}

func json(_ object: [String: Any]) -> String {
    String(data: try! JSONSerialization.data(withJSONObject: object, options: [.sortedKeys]), encoding: .utf8)!
}

// MARK: window geometry, shared by both apps

// RVF_FRAME="x,y,w,h" replaces it for runs where an app picks its own frame that can't be set
// beforehand (Finder's default for a folder it has never shown); the driver records it.
let frameOverride = ProcessInfo.processInfo.environment["RVF_FRAME"]?.split(separator: ",").compactMap { Double($0) }
let windowOrigin = frameOverride.map { CGPoint(x: $0[0], y: $0[1]) } ?? CGPoint(x: 100, y: 100)
let windowSize = frameOverride.map { CGSize(width: $0[2], height: $0[3]) } ?? CGSize(width: 960, height: 620)

// MARK: Accessibility

func attr(_ e: AXUIElement, _ name: String) -> AnyObject? {
    var value: AnyObject?
    return AXUIElementCopyAttributeValue(e, name as CFString, &value) == .success ? value : nil
}

func count(_ e: AXUIElement, _ name: String) -> Int {
    var n: CFIndex = 0
    return AXUIElementGetAttributeValueCount(e, name as CFString, &n) == .success ? n : -1
}

func children(_ e: AXUIElement) -> [AXUIElement] { attr(e, "AXChildren") as? [AXUIElement] ?? [] }
func role(_ e: AXUIElement) -> String { attr(e, "AXRole") as? String ?? "" }

func frame(_ e: AXUIElement) -> [String: Double] {
    var p = CGPoint.zero, s = CGSize.zero
    if let v = attr(e, "AXPosition") { AXValueGetValue(v as! AXValue, .cgPoint, &p) }
    if let v = attr(e, "AXSize") { AXValueGetValue(v as! AXValue, .cgSize, &s) }
    return ["x": p.x, "y": p.y, "w": s.width, "h": s.height]
}

/// RVF_SMOKE=1 (harness smoke tests only) keeps runs whatever the window frame; such runs are
/// marked "smoke" and never published.
let smoke = ProcessInfo.processInfo.environment["RVF_SMOKE"] != nil

func atSharedFrame(_ f: [String: Double]) -> Bool {
    abs(f["x"]! - windowOrigin.x) < 1 && abs(f["y"]! - windowOrigin.y) < 1
        && abs(f["w"]! - windowSize.width) < 1 && abs(f["h"]! - windowSize.height) < 1
}

/// Moves and sizes the window to the shared geometry, retrying while the app settles.
func place(_ window: AXUIElement) {
    var p = windowOrigin, s = windowSize
    for _ in 0..<40 {
        AXUIElementSetAttributeValue(window, "AXPosition" as CFString, AXValueCreate(.cgPoint, &p)!)
        AXUIElementSetAttributeValue(window, "AXSize" as CFString, AXValueCreate(.cgSize, &s)!)
        if atSharedFrame(frame(window)) { return }
        spin(50)
    }
}

func window(of pid: pid_t, titled title: String) -> AXUIElement? {
    let app = AXUIElementCreateApplication(pid)
    AXUIElementSetMessagingTimeout(app, 2)
    return (attr(app, "AXWindows") as? [AXUIElement] ?? []).first { attr($0, "AXTitle") as? String == title }
}

/// What an app's window shows right now: the name in its first visible row, and its loaded count
/// (nil while unknown, e.g. Rune Explorer's "Loading…").
struct Shown {
    var firstName: String?
    var loaded: Int?
}

enum App: String {
    case finder, rune

    func shown(_ window: AXUIElement) -> Shown {
        switch self {
        case .finder: return finderShown(window)
        case .rune: return runeShown(window)
        }
    }
}

/// Finder's list view is an AXOutline with several columns (the sidebar has one). Its children
/// are every row, so only AXVisibleRows is read, never AXChildren.
func finderList(_ e: AXUIElement, depth: Int = 0) -> AXUIElement? {
    if role(e) == "AXOutline" { return count(e, "AXColumns") > 1 ? e : nil }
    if depth > 5 { return nil }
    for k in children(e) { if let found = finderList(k, depth: depth + 1) { return found } }
    return nil
}

func finderShown(_ window: AXUIElement) -> Shown {
    guard let list = finderList(window) else { return Shown() }
    let rows = attr(list, "AXVisibleRows") as? [AXUIElement] ?? []
    let name = rows.first.flatMap { row in
        children(row).first.flatMap { cell in
            children(cell).first { role($0) == "AXTextField" }.flatMap { attr($0, "AXValue") as? String }
        }
    }
    return Shown(firstName: name, loaded: count(list, "AXRows"))
}

/// Rune Explorer: the title bar's count text (digits once loaded) and the list's scroll area,
/// whose rows are buttons with the name as their first text. The tree holds only visible rows.
func runeShown(_ window: AXUIElement) -> Shown {
    var shown = Shown()
    func firstText(_ e: AXUIElement, _ depth: Int) -> String? {
        if role(e) == "AXStaticText", let v = attr(e, "AXValue") as? String, !v.isEmpty { return v }
        guard depth < 8 else { return nil }
        for k in children(e) { if let t = firstText(k, depth + 1) { return t } }
        return nil
    }
    func firstRow(_ e: AXUIElement, _ depth: Int) -> String? {
        if role(e) == "AXButton" { return firstText(e, 0) }
        guard depth < 8 else { return nil }
        for k in children(e) { if let name = firstRow(k, depth + 1) { return name } }
        return nil
    }
    func walk(_ e: AXUIElement, _ depth: Int) {
        switch role(e) {
        case "AXScrollArea":
            if shown.firstName == nil {
                shown.firstName = firstRow(e, 0) ?? firstText(e, 0)
            }
        case "AXStaticText":
            if let v = attr(e, "AXValue") as? String, !v.isEmpty, v.allSatisfy(\.isNumber) { shown.loaded = Int(v) }
        default:
            if depth < 12 { for k in children(e) { walk(k, depth + 1) } }
        }
    }
    walk(window, 0)
    return shown
}

/// Polls until the window titled `title` lists an expected entry, then until its count is
/// `expected`. Times are ms since `t0`.
func watch(_ app: App, pid: () -> pid_t?, title: String, names: Set<String>, expected: Int, from t0: UInt64,
           timeoutMs: Double = 60_000) -> [String: Any] {
    var out: [String: Any] = [:]
    var polls = 0, worstPoll = 0.0
    var win: AXUIElement?
    while since(t0) < timeoutMs {
        let p0 = now()
        polls += 1
        if win == nil, let pid = pid() { win = window(of: pid, titled: title) }
        if let w = win {
            if out["window_ms"] == nil { out["window_ms"] = since(t0) }
            let s = app.shown(w)
            if out["first_ms"] == nil, let name = s.firstName, names.isEmpty || names.contains(name) { out["first_ms"] = since(t0) }
            if out["first_ms"] != nil, s.loaded == expected {
                out["loaded_ms"] = since(t0)
                out["frame"] = frame(w)
                break
            }
            if attr(w, "AXTitle") as? String != title { win = nil }
        }
        worstPoll = max(worstPoll, since(p0))
        spin(1)
    }
    out["polls"] = polls
    out["worst_poll_ms"] = worstPoll
    if out["loaded_ms"] == nil { out["timeout"] = true }
    return out
}

// MARK: launching and closing

func finderPid() -> pid_t? {
    NSRunningApplication.runningApplications(withBundleIdentifier: "com.apple.finder").first?.processIdentifier
}

/// Harness folders all start with this, so only their windows are ever closed.
let prefix = "rvf-"

/// Closes Finder windows (and tabs) showing harness folders, by pressing their close buttons.
func closeFinderWindows() {
    guard let pid = finderPid() else { return }
    let app = AXUIElementCreateApplication(pid)
    for _ in 0..<50 {
        let windows = attr(app, "AXWindows") as? [AXUIElement] ?? []
        guard let w = windows.first(where: { (attr($0, "AXTitle") as? String)?.hasPrefix(prefix) == true }),
              let button = attr(w, "AXCloseButton") else { return }
        AXUIElementPerformAction(button as! AXUIElement, "AXPress" as CFString)
        spin(50)
    }
}

/// `open <dir>`: LaunchServices hands the folder to Finder, which opens a window for it.
func openInFinder(_ dir: String) {
    NSWorkspace.shared.open(URL(fileURLWithPath: dir, isDirectory: true))
}

var runePid: pid_t?

/// Launches Rune Explorer through LaunchServices (as `open` does), showing `dir`.
func launchRune(_ dir: String) {
    guard let bundle = ProcessInfo.processInfo.environment["RUNE_EXPLORER_APP"] else { fail("set RUNE_EXPLORER_APP") }
    let config = NSWorkspace.OpenConfiguration()
    config.arguments = [dir]
    // RUNE_EXPLORER_WINDOW_AT only applies with RUNE_EXPLORER_BENCH=1, which also prints a few
    // startup timing lines to stderr.
    config.environment = [
        "RUNE_EXPLORER_BENCH": "1",
        "RUNE_EXPLORER_WINDOW_AT": "\(Int(windowOrigin.x)),\(Int(windowOrigin.y))",
    ]
    config.createsNewApplicationInstance = true
    config.activates = true
    NSWorkspace.shared.openApplication(at: URL(fileURLWithPath: bundle), configuration: config) { app, error in
        if let error { fail("launch: \(error)") }
        runePid = app?.processIdentifier
    }
}

func quitRune() {
    guard let pid = runePid else { return }
    kill(pid, SIGTERM)
    let t0 = now()
    while kill(pid, 0) == 0, since(t0) < 5000 { spin(5) }
    runePid = nil
}

func activate(_ pid: pid_t, _ window: AXUIElement) {
    NSRunningApplication(processIdentifier: pid)?.activate()
    AXUIElementPerformAction(window, "AXRaise" as CFString)
    spin(300)
}

// MARK: input

let hid = CGEventSource(stateID: .hidSystemState)

func key(_ code: CGKeyCode, cmd: Bool = false) {
    for down in [true, false] {
        let e = CGEvent(keyboardEventSource: hid, virtualKey: code, keyDown: down)!
        e.flags = cmd ? .maskCommand : []
        e.post(tap: .cghidEventTap)
    }
}

let downArrow: CGKeyCode = 125

func click(_ point: CGPoint) {
    for type in [CGEventType.leftMouseDown, .leftMouseUp] {
        CGEvent(mouseEventSource: hid, mouseType: type, mouseCursorPosition: point, mouseButton: .left)!
            .post(tap: .cghidEventTap)
        spin(30)
    }
}

/// One scroll event. `phase` is the gesture phase (1 began, 2 changed, 4 ended) and `momentum`
/// the momentum phase (1 begin, 2 continue, 3 end); 0 for neither, as a mouse wheel sends.
struct Scroll {
    var at: Double // ms after the first event
    var pixels: Int32
    var continuous: Bool
    var phase: Int64 = 0
    var momentum: Int64 = 0

    func post() {
        let e = CGEvent(scrollWheelEvent2Source: hid, units: .pixel, wheelCount: 1, wheel1: pixels, wheel2: 0, wheel3: 0)!
        e.setIntegerValueField(.scrollWheelEventIsContinuous, value: continuous ? 1 : 0)
        e.setIntegerValueField(CGEventField(rawValue: 99)!, value: phase) // kCGScrollWheelEventScrollPhase
        e.setIntegerValueField(CGEventField(rawValue: 123)!, value: momentum) // kCGScrollWheelEventMomentumPhase
        e.post(tap: .cghidEventTap)
    }
}

let tick = 1000.0 / 120

/// A trackpad flick: a 2 s two-finger gesture of -30 px per event at 120 Hz (began, changed…,
/// ended), then momentum events decaying by 6 % per event until under 1 px (begin, continue…, end).
func phasedScroll() -> [Scroll] {
    var events = (0..<240).map { i in
        Scroll(at: Double(i) * tick, pixels: -30, continuous: true, phase: i == 0 ? 1 : 2)
    }
    events.append(Scroll(at: 240 * tick, pixels: 0, continuous: true, phase: 4))
    var delta = 30.0, i = 241
    while delta >= 1 {
        events.append(Scroll(at: Double(i) * tick, pixels: -Int32(delta.rounded()), continuous: true,
                             momentum: i == 241 ? 1 : 2))
        delta *= 0.94
        i += 1
    }
    events.append(Scroll(at: Double(i) * tick, pixels: 0, continuous: true, momentum: 3))
    return events
}

/// Phaseless scrolling: the same -30 px per event at 120 Hz for 2 s with no gesture or momentum
/// phases, either not marked continuous (as a mouse wheel) or marked continuous (as some
/// smooth-scrolling mice and synthetic events).
func phaselessScroll(continuous: Bool) -> [Scroll] {
    (0..<240).map { Scroll(at: Double($0) * tick, pixels: -30, continuous: continuous) }
}

// MARK: frame capture

/// Rows of the list area that hold text: scanlines whose luminance range exceeds a contrast
/// threshold, inside the part of the window both apps fill with list rows (right of Finder's
/// sidebar, below its column header, above its path and status bars). A listed folder fills it
/// with text; an empty or one-row list barely registers.
func inkedLines(_ pb: CVPixelBuffer) -> Int {
    CVPixelBufferLockBaseAddress(pb, .readOnly)
    defer { CVPixelBufferUnlockBaseAddress(pb, .readOnly) }
    guard let base = CVPixelBufferGetBaseAddress(pb)?.assumingMemoryBound(to: UInt8.self) else { return -1 }
    let w = CVPixelBufferGetWidth(pb), h = CVPixelBufferGetHeight(pb), stride = CVPixelBufferGetBytesPerRow(pb)
    let x0 = w * 30 / 100, x1 = w * 95 / 100, y0 = h * 18 / 100, y1 = h * 88 / 100
    var lines = 0
    for y in y0..<y1 {
        let row = base + y * stride
        var lo = 255, hi = 0
        for x in Swift.stride(from: x0, to: x1, by: 3) {
            let p = row + x * 4 // BGRA
            let l = (Int(p[0]) + 2 * Int(p[1]) + Int(p[2])) >> 2
            lo = min(lo, l)
            hi = max(hi, l)
        }
        if hi - lo > 60 { lines += 1 }
    }
    return lines
}

/// Changed frames (status .complete) with their display time and, when `ink` is set, their
/// inked-line count.
final class FrameLog: NSObject, SCStreamOutput {
    let ink: Bool
    private var samples: [(UInt64, Int)] = []
    private let lock = NSLock()

    init(ink: Bool) { self.ink = ink }

    func stream(_ stream: SCStream, didOutputSampleBuffer buffer: CMSampleBuffer, of type: SCStreamOutputType) {
        guard type == .screen,
              let infos = CMSampleBufferGetSampleAttachmentsArray(buffer, createIfNecessary: false) as? [[SCStreamFrameInfo: Any]],
              let info = infos.first,
              (info[.status] as? Int).flatMap(SCFrameStatus.init(rawValue:)) == .complete,
              let t = info[.displayTime] as? UInt64 else { return }
        let lines = ink ? CMSampleBufferGetImageBuffer(buffer).map(inkedLines) ?? -1 : -1
        lock.lock(); samples.append((t, lines)); lock.unlock()
    }

    var all: [(UInt64, Int)] { lock.lock(); defer { lock.unlock() }; return samples }
    var times: [UInt64] { all.map(\.0) }

    /// When the list first showed entries: the first frame at or after `t0` with at least half
    /// the inked lines of the last frame (the settled, listed folder), and at least 8.
    func visible(after t0: UInt64) -> [String: Any] {
        let frames = all.filter { $0.0 >= t0 }
        let before = all.last { $0.0 < t0 }?.1 ?? 0
        guard let final = frames.last?.1 else { return ["visible_error": "no frames"] }
        let threshold = max(8, final / 2)
        var out: [String: Any] = [
            "ink_before": before, "ink_final": final,
            "ink_frames": frames.prefix(400).map { [ms($0.0 - t0), Double($0.1)] },
        ]
        if let hit = frames.first(where: { $0.1 >= threshold }) { out["visible_ms"] = ms(hit.0 - t0) }
        return out
    }
}

func await_<T>(_ body: @escaping (@escaping (T) -> Void) -> Void) -> T {
    var result: T?
    body { result = $0 }
    while result == nil { spin(2) }
    return result!
}

func shareable() -> SCShareableContent {
    await_ { done in
        SCShareableContent.getExcludingDesktopWindows(false, onScreenWindowsOnly: true) { c, e in
            if let e { fail("ScreenCaptureKit: \(e)") }
            done(c!)
        }
    }
}

func start(_ filter: SCContentFilter, _ config: SCStreamConfiguration, ink: Bool) -> (SCStream, FrameLog) {
    config.minimumFrameInterval = CMTime(value: 1, timescale: 240)
    config.queueDepth = 8
    config.showsCursor = false
    config.pixelFormat = kCVPixelFormatType_32BGRA
    let stream = SCStream(filter: filter, configuration: config, delegate: nil)
    let log = FrameLog(ink: ink)
    try! stream.addStreamOutput(log, type: .screen, sampleHandlerQueue: DispatchQueue(label: "frames"))
    let _: Bool = await_ { done in stream.startCapture { e in if let e { fail("capture: \(e)") }; done(true) } }
    return (stream, log)
}

func stop(_ stream: SCStream) {
    let _: Bool = await_ { done in stream.stopCapture { _ in done(true) } }
}

/// Captures one existing window of `pid`.
func capture(pid: pid_t, title: String, ink: Bool) -> (SCStream, FrameLog) {
    guard let w = shareable().windows.first(where: { $0.owningApplication?.processID == pid && $0.title == title })
    else { fail("no capturable window \(title)") }
    let config = SCStreamConfiguration()
    config.width = Int(w.frame.width * 2)
    config.height = Int(w.frame.height * 2)
    return start(SCContentFilter(desktopIndependentWindow: w), config, ink: ink)
}

/// Captures the shared window rectangle of the screen, leaving out every window on screen now
/// (so only windows that appear later, i.e. the one being opened, are seen).
func captureNewWindows() -> (SCStream, FrameLog) {
    let content = shareable()
    let rect = CGRect(origin: windowOrigin, size: windowSize)
    guard let display = content.displays.first(where: { $0.frame.contains(rect) }) else { fail("no display holds the window frame") }
    let config = SCStreamConfiguration()
    config.sourceRect = rect.offsetBy(dx: -display.frame.minX, dy: -display.frame.minY)
    config.width = Int(rect.width * 2)
    config.height = Int(rect.height * 2)
    return start(SCContentFilter(display: display, excludingWindows: content.windows), config, ink: true)
}

// MARK: commands

func loadNames(_ path: String) -> Set<String> {
    Set((try! String(contentsOfFile: path, encoding: .utf8)).split(separator: "\n").map(String.init))
}

/// Shows `dir` in `app` with the window placed, fully loaded; returns the pid and window.
func show(_ app: App, _ dir: String, names: Set<String>, expected: Int) -> (pid_t, AXUIElement) {
    let title = (dir as NSString).lastPathComponent
    let t0 = now()
    switch app {
    case .finder:
        openInFinder(dir)
    case .rune:
        launchRune(dir)
    }
    let pid: () -> pid_t? = { app == .finder ? finderPid() : runePid }
    let seen = watch(app, pid: pid, title: title, names: names, expected: expected, from: t0)
    guard seen["timeout"] == nil, let p = pid(), let w = window(of: p, titled: title) else { fail("setup: \(dir) never loaded") }
    place(w)
    return (p, w)
}

func close(_ app: App) {
    switch app {
    case .finder: closeFinderWindows()
    case .rune: quitRune()
    }
}

/// Prints the run (marked aborted unless the window had the shared frame) and exits; an aborted
/// run exits 3 so the driver retries it.
func finish(_ app: App, _ run: [String: Any], frame f: [String: Double]?) -> Never {
    var out = run
    if let f { out["frame"] = f }
    let ok = smoke || (f.map(atSharedFrame) ?? false)
    if smoke { out["smoke"] = true }
    if !ok { out["aborted"] = "window not at \(Int(windowSize.width))x\(Int(windowSize.height)) at \(Int(windowOrigin.x)),\(Int(windowOrigin.y))" }
    print(json(out))
    close(app)
    exit(ok ? 0 : 3)
}

let args = CommandLine.arguments
guard args.count >= 2 else { fail("usage: see the header of bench/finder/probe.swift") }

switch args[1] {
case "navigate":
    // The window shows <parent>, whose only entry is <child>. Down selects it, then Cmd+Down
    // opens it in place; timed from posting Cmd+Down. Aborted if the window is not at the shared
    // frame before or after.
    let app = App(rawValue: args[2])!, parent = args[3], child = args[4]
    let expected = Int(args[5])!, names = loadNames(args[6])
    let (pid, w) = show(app, parent, names: [child], expected: 1)
    activate(pid, w)
    key(downArrow)
    spin(300)
    guard smoke || atSharedFrame(frame(w)) else { finish(app, ["pid": Int(pid)], frame: frame(w)) }
    let (stream, log) = capture(pid: pid, title: (parent as NSString).lastPathComponent, ink: true)
    spin(300)
    let t0 = now()
    key(downArrow, cmd: true)
    var out = watch(app, pid: { pid }, title: child, names: names, expected: expected, from: t0)
    spin(300)
    stop(stream)
    out.merge(log.visible(after: t0)) { a, _ in a }
    out["pid"] = Int(pid)
    finish(app, out, frame: window(of: pid, titled: child).map(frame))

case "open":
    // Finder: a new window via LaunchServices `open <dir>` (Finder already running).
    // Rune Explorer: a new process via LaunchServices with <dir> as its argument.
    // Each app places the window itself (Finder from the folder's saved view, ours from
    // RUNE_EXPLORER_WINDOW_AT and its default size); aborted unless it lands on the shared frame.
    let app = App(rawValue: args[2])!, dir = args[3], expected = Int(args[4])!, names = loadNames(args[5])
    let title = (dir as NSString).lastPathComponent
    let (stream, log) = captureNewWindows()
    spin(300)
    let t0 = now()
    switch app {
    case .finder: openInFinder(dir)
    case .rune: launchRune(dir)
    }
    let pid: () -> pid_t? = { app == .finder ? finderPid() : runePid }
    var out = watch(app, pid: pid, title: title, names: names, expected: expected, from: t0)
    spin(300)
    stop(stream)
    out.merge(log.visible(after: t0)) { a, _ in a }
    out["finder_pid"] = finderPid().map(Int.init) ?? -1
    finish(app, out, frame: pid().flatMap { window(of: $0, titled: title) }.map(frame))

case "copy":
    // The window shows <dir>. The sources (one path per line) go on the clipboard as file URLs, as
    // a Copy in either app leaves them, then Cmd+V pastes; timed from posting it until every item
    // is on disk with its source's size and modification time (which both apps set last). The
    // user's clipboard is put back afterwards.
    let app = App(rawValue: args[2])!, dir = args[3], expected = Int(args[4])!
    let sources = try! String(contentsOfFile: args[5], encoding: .utf8).split(separator: "\n").map { URL(fileURLWithPath: String($0)) }
    var items: [(String, stat)] = []
    for source in sources {
        let base = source.deletingLastPathComponent().path + "/"
        var s = stat()
        guard lstat(source.path, &s) == 0 else { fail("no source \(source.path)") }
        items.append((source.lastPathComponent, s))
        for case let inside as String in FileManager.default.enumerator(atPath: source.path) ?? .init() {
            let path = source.path + "/" + inside
            lstat(path, &s)
            items.append((String(path.dropFirst(base.count)), s))
        }
    }
    let (pid, w) = show(app, dir, names: [], expected: expected)
    activate(pid, w)
    let board = NSPasteboard.general
    let saved = (board.pasteboardItems ?? []).map { item in
        let copy = NSPasteboardItem()
        for type in item.types { if let data = item.data(forType: type) { copy.setData(data, forType: type) } }
        return copy
    }
    board.clearContents()
    board.writeObjects(sources as [NSURL])
    spin(300)
    let t0 = now()
    key(9, cmd: true) // V
    var out: [String: Any] = ["items": items.count, "pid": Int(pid)]
    var placed = 0
    while placed < items.count, since(t0) < 120_000 {
        let (name, source) = items[placed]
        var s = stat()
        let there = lstat(dir + "/" + name, &s) == 0
        let whole = s.st_mode & S_IFMT == S_IFDIR || (s.st_size == source.st_size && s.st_mtimespec.tv_sec == source.st_mtimespec.tv_sec)
        if there && whole {
            placed += 1
            if out["first_item_ms"] == nil { out["first_item_ms"] = since(t0) }
        } else {
            spin(1)
        }
    }
    if placed == items.count { out["done_ms"] = since(t0) } else { out["timeout"] = true; out["placed"] = placed }
    board.clearContents()
    board.writeObjects(saved)
    spin(1500)
    finish(app, out, frame: frame(w))

case "prepare-finder":
    // Opens <dir> in Finder, moves the window to the shared frame and closes it, so Finder
    // remembers that frame for the folder; then reopens it with `open` to check Finder restores
    // it, as the warm `open` runs need.
    let dir = args[2], expected = Int(args[3])!
    let (_, w) = show(.finder, dir, names: [], expected: expected)
    spin(500)
    let placed = frame(w)
    closeFinderWindows()
    spin(500)
    openInFinder(dir)
    let t0 = now()
    var reopened: [String: Double]?
    while reopened == nil, since(t0) < 10_000 {
        if let pid = finderPid(), let w = window(of: pid, titled: (dir as NSString).lastPathComponent) { spin(300); reopened = frame(w) }
        spin(20)
    }
    closeFinderWindows()
    let ok = atSharedFrame(placed) && reopened.map(atSharedFrame) == true
    print(json(["placed": placed, "reopened": reopened ?? [:], "ok": ok]))
    exit(ok || smoke ? 0 : 3)

case "relaunch-finder":
    // Quits Finder (SIGTERM, as `killall Finder`), waits for it to exit, then times `open <dir>`
    // until the folder is listed. Reports whether macOS had already relaunched Finder by then.
    let dir = args[2], expected = Int(args[3])!, names = loadNames(args[4])
    let title = (dir as NSString).lastPathComponent
    guard let old = finderPid() else { fail("Finder is not running") }
    let (stream, log) = captureNewWindows()
    spin(300)
    kill(old, SIGTERM)
    let k0 = now()
    while kill(old, 0) == 0, since(k0) < 10_000 { spin(1) }
    let exitMs = since(k0)
    let relaunchedBefore = finderPid().map { $0 != old } ?? false
    let t0 = now()
    openInFinder(dir)
    let pid: () -> pid_t? = { finderPid().flatMap { $0 == old ? nil : $0 } }
    var out = watch(.finder, pid: pid, title: title, names: names, expected: expected, from: t0)
    spin(300)
    stop(stream)
    out.merge(log.visible(after: t0)) { a, _ in a }
    out["old_finder_exit_ms"] = exitMs
    out["finder_running_at_t0"] = relaunchedBefore
    spin(200)
    finish(.finder, out, frame: pid().flatMap { window(of: $0, titled: title) }.map(frame))

case "input":
    // The window shows <dir> fully loaded. A click selects a row; then 60 Down presses 150 ms
    // apart, or a phased (trackpad) or phaseless (mouse wheel) scroll. Times every changed frame.
    // Aborted if the window is not at the shared frame before or after.
    let app = App(rawValue: args[2])!, dir = args[3], expected = Int(args[4])!, mode = args[5]
    let title = (dir as NSString).lastPathComponent
    let (pid, w) = show(app, dir, names: [], expected: expected)
    activate(pid, w)
    let f = frame(w)
    guard smoke || atSharedFrame(f) else { finish(app, ["mode": mode], frame: f) }
    let inside = CGPoint(x: f["x"]! + f["w"]! * 0.75, y: f["y"]! + 160)
    CGWarpMouseCursorPosition(inside)
    click(inside)
    spin(500)
    let (stream, log) = capture(pid: pid, title: title, ink: false)
    spin(700)
    var posts: [UInt64] = []
    let start = now()
    if mode == "arrows" {
        for i in 0..<60 {
            mach_wait_until(start + ticks(ms: Double(i) * 150))
            posts.append(now())
            key(downArrow)
        }
        spin(300)
    } else {
        guard let events = [
            "scroll-phased": phasedScroll(),
            "scroll-phaseless": phaselessScroll(continuous: false),
            "scroll-phaseless-continuous": phaselessScroll(continuous: true),
        ][mode]
        else { fail("unknown input mode \(mode)") }
        for e in events {
            mach_wait_until(start + ticks(ms: e.at))
            posts.append(now())
            e.post()
        }
        spin(800)
    }
    stop(stream)
    finish(app, [
        "mode": mode,
        "posts_ms": posts.map { ms($0 - start) },
        "frames_ms": log.times.filter { $0 >= start }.map { ms($0 - start) },
        "pid": Int(pid),
    ], frame: frame(w))

default:
    fail("unknown command \(args[1])")
}
