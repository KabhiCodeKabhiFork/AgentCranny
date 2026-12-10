// Agent Cranny launcher: a menu-bar switch in the "3a" design, on an off-white plate.
// Left-click the menu-bar icon to show/hide the popover (power button, agents, Dashboard →).
// The popover stays up until minimized (–) or the icon is clicked; closing it never quits the app.
// Right-click the icon for Quit.
//   agentCranny --render-icon <png>  render the 1024px app icon (used by build.sh)
import AppKit
import CoreText

// MARK: - Design tokens

extension NSColor {
    convenience init(hex: UInt32, alpha: CGFloat = 1) {
        self.init(srgbRed: CGFloat((hex >> 16) & 0xff) / 255, green: CGFloat((hex >> 8) & 0xff) / 255,
                  blue: CGFloat(hex & 0xff) / 255, alpha: alpha)
    }
}

enum Palette {
    static let yellow = NSColor(hex: 0xffd60a)
    static let ink = NSColor(hex: 0x0e0e0c)
    static let paper = NSColor(hex: 0xf3ebda) // off-white plate; yellow is only ever used on ink
    static let slate = NSColor(hex: 0x4a4740)
    static let cream = NSColor(hex: 0xefeadb)
    static let muted = NSColor(hex: 0x8a8573)
    static let dotIdle = NSColor(hex: 0x5e5a4c)
    static let dotOff = NSColor(hex: 0x3a382e)
}

let logoYellow = NSColor(hex: 0xf5c518)
let panelInk = NSColor(hex: 0x000000)

/// The Agent Cranny logo (Claude Design "Agent Cranny Logo"): twelve 48×15 bars with 4-unit
/// rounded ends, each at ±45°, on a 51-unit lattice. Centres in SVG units (y down).
let logoBars: [(x: CGFloat, y: CGFloat, deg: CGFloat)] = [
    (177, 110, 45), (227, 110, -45),
    (125, 161, 45), (177, 161, -45), (227, 161, 45), (279, 161, -45),
    (125, 212, -45), (177, 212, 45), (227, 212, -45), (279, 212, 45),
    (177, 263, -45), (227, 263, 45),
]
/// Tight bounds of the drawn bars: x 102.7…301.3, y 87.7…285.3.
let logoBounds = NSRect(x: 102.7, y: 87.7, width: 198.6, height: 197.6)

/// Fills the logo centred in `rect`. Expects a flipped (y-down) context, like the SVG.
func drawLogo(in rect: NSRect, color: NSColor) {
    let s = min(rect.width / logoBounds.width, rect.height / logoBounds.height)
    let ox = rect.midX - logoBounds.midX * s, oy = rect.midY - logoBounds.midY * s
    color.setFill()
    for bar in logoBars {
        let t = NSAffineTransform()
        t.translateX(by: ox + bar.x * s, yBy: oy + bar.y * s)
        t.rotate(byDegrees: bar.deg)
        let path = NSBezierPath(roundedRect: NSRect(x: -24 * s, y: -7.5 * s, width: 48 * s, height: 15 * s), xRadius: 4 * s, yRadius: 4 * s)
        path.transform(using: t as AffineTransform)
        path.fill()
    }
}

enum Fonts {
    /// Registers the bundled Cormorant Garamond / Lora files; falls back to the system serif.
    static func register() {
        guard let dir = Bundle.main.resourceURL?.appendingPathComponent("Fonts"),
              let files = try? FileManager.default.contentsOfDirectory(at: dir, includingPropertiesForKeys: nil) else { return }
        for url in files { CTFontManagerRegisterFontsForURL(url as CFURL, .process, nil) }
    }

    private static func serifFallback(_ size: CGFloat, italic: Bool) -> NSFont {
        var d = NSFont.systemFont(ofSize: size).fontDescriptor.withDesign(.serif) ?? NSFont.systemFont(ofSize: size).fontDescriptor
        if italic { d = d.withSymbolicTraits(.italic) }
        return NSFont(descriptor: d, size: size) ?? .systemFont(ofSize: size)
    }

    static func heading(_ size: CGFloat, italic: Bool = false) -> NSFont {
        let name = italic ? "CormorantGaramondLight-Italic" : "CormorantGaramondLight-Regular"
        return NSFont(name: name, size: size)
            ?? NSFont(name: italic ? "Cormorant Garamond Italic" : "Cormorant Garamond", size: size)
            ?? NSFontManager.shared.font(withFamily: "Cormorant Garamond Light", traits: italic ? .italicFontMask : [], weight: 5, size: size)
            ?? serifFallback(size, italic: italic)
    }

    static func body(_ size: CGFloat) -> NSFont {
        NSFont(name: "Lora-Regular", size: size)
            ?? NSFontManager.shared.font(withFamily: "Lora", traits: [], weight: 5, size: size)
            ?? serifFallback(size, italic: false)
    }
}

/// "Agent Cranny", as in the dashboard header.
func wordmark(size: CGFloat, color: NSColor) -> NSAttributedString {
    let s = NSMutableAttributedString(string: "Agent Cranny", attributes: [.font: Fonts.heading(size), .foregroundColor: color, .kern: size * 0.04])
    let centered = NSMutableParagraphStyle()
    centered.alignment = .center
    s.addAttribute(.paragraphStyle, value: centered, range: NSRange(location: 0, length: s.length))
    return s
}

func label(_ text: String = "", font: NSFont, color: NSColor) -> NSTextField {
    let l = NSTextField(labelWithString: text)
    l.font = font
    l.textColor = color
    l.lineBreakMode = .byTruncatingTail
    return l
}

final class FillView: NSView {
    init(_ color: NSColor) {
        super.init(frame: .zero)
        wantsLayer = true
        layer?.backgroundColor = color.cgColor
    }
    required init?(coder: NSCoder) { fatalError() }
}

// MARK: - Power button (112pt circle, 1.5pt ink border, hover ring)

final class PowerButton: NSView {
    var on = false { didSet { needsDisplay = true } }
    var busy = false { didSet { needsDisplay = true } }
    var onPress: (() -> Void)?
    private var hover = false { didSet { needsDisplay = true } }
    private let diameter: CGFloat = 112
    private let ring: CGFloat = 6

    override var isFlipped: Bool { true }
    override var intrinsicContentSize: NSSize { NSSize(width: diameter + ring * 2, height: diameter + ring * 2) }
    override var acceptsFirstResponder: Bool { true }
    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }

    override func updateTrackingAreas() {
        trackingAreas.forEach(removeTrackingArea)
        addTrackingArea(NSTrackingArea(rect: bounds, options: [.mouseEnteredAndExited, .activeAlways, .inVisibleRect], owner: self))
    }
    override func mouseEntered(with event: NSEvent) { hover = true; NSCursor.pointingHand.set() }
    override func mouseExited(with event: NSEvent) { hover = false; NSCursor.arrow.set() }
    override func mouseUp(with event: NSEvent) {
        if bounds.contains(convert(event.locationInWindow, from: nil)) { onPress?() }
    }
    override func keyDown(with event: NSEvent) {
        if event.charactersIgnoringModifiers == " " || event.keyCode == 36 { onPress?() } else { super.keyDown(with: event) }
    }

    override func draw(_ dirtyRect: NSRect) {
        let circle = NSRect(x: ring, y: ring, width: diameter, height: diameter)
        if hover && !busy {
            Palette.ink.withAlphaComponent(0x1f / 255.0).setFill()
            NSBezierPath(ovalIn: bounds).fill()
            Palette.paper.setFill()
            NSBezierPath(ovalIn: circle.insetBy(dx: -0.75, dy: -0.75)).fill()
        }
        let path = NSBezierPath(ovalIn: circle.insetBy(dx: 0.75, dy: 0.75))
        if on { Palette.ink.setFill(); path.fill() }
        Palette.ink.setStroke()
        path.lineWidth = 1.5
        path.stroke()

        // The Agent Cranny logo as the button glyph: ink on yellow when off, yellow on ink when on.
        let glyph = circle.insetBy(dx: circle.width * 0.26, dy: circle.height * 0.26)
        drawLogo(in: glyph, color: (on ? logoYellow : Palette.ink).withAlphaComponent(busy ? 0.45 : 1))
    }

    override func isAccessibilityElement() -> Bool { true }
    override func accessibilityRole() -> NSAccessibility.Role? { .button }
    override func accessibilityLabel() -> String? { on ? "Stop gateway" : "Start gateway" }
    override func accessibilityPerformPress() -> Bool { onPress?(); return true }
}

// MARK: - Gateway state

struct AgentState { let id: String; let name: String; let ready: Bool }

enum GatewayState: Equatable { case stopped, starting, running, stopping }

let host = "127.0.0.1:8787"
let base = URL(string: "http://\(host)")!

func readToken() -> String {
    ((try? String(contentsOfFile: NSHomeDirectory() + "/.agentcranny/token", encoding: .utf8)) ?? "")
        .trimmingCharacters(in: .whitespacesAndNewlines)
}

func getJSON(_ path: String, auth: Bool, done: @escaping (Any?) -> Void) {
    var req = URLRequest(url: base.appendingPathComponent(path), timeoutInterval: 2)
    if auth { req.setValue("Bearer \(readToken())", forHTTPHeaderField: "Authorization") }
    URLSession.shared.dataTask(with: req) { data, resp, _ in
        let ok = (resp as? HTTPURLResponse)?.statusCode == 200
        let json = ok ? data.flatMap { try? JSONSerialization.jsonObject(with: $0) } : nil
        DispatchQueue.main.async { done(json) }
    }.resume()
}

// MARK: - Popover content (320pt wide)

final class PlateController: NSViewController {
    let power = PowerButton()
    let headline = label(font: Fonts.heading(26), color: Palette.ink)
    let sub = label(font: Fonts.body(13), color: Palette.slate)
    let agentsRow = NSStackView()
    let dashboard = NSButton(title: "", target: nil, action: nil)
    let minimize = NSButton(title: "", target: nil, action: nil)

    override func loadView() {
        let pad: CGFloat = 20 // one inset for header, plate and bar so their edges line up

        // Title above the button; minimize pinned to the top-right corner of the plate.
        let name = label(font: Fonts.heading(24), color: Palette.ink)
        let centred = NSMutableParagraphStyle()
        centred.alignment = .center
        name.attributedStringValue = NSAttributedString(string: "Agent Cranny", attributes: [
            .font: Fonts.heading(24), .foregroundColor: Palette.ink, .kern: 0.96, // 0.04em, as designed
            .paragraphStyle: centred,
        ])
        minimize.image = NSImage(systemSymbolName: "minus", accessibilityDescription: "Minimize to menu bar")?
            .withSymbolConfiguration(.init(pointSize: 13, weight: .medium))
        minimize.isBordered = false
        minimize.contentTintColor = Palette.slate
        minimize.toolTip = "Minimize to the menu bar (click the icon there to bring it back)"
        minimize.translatesAutoresizingMaskIntoConstraints = false

        // Centre: power button, then state text.
        for l in [headline, sub] {
            l.alignment = .center
            l.lineBreakMode = .byTruncatingTail
        }
        power.translatesAutoresizingMaskIntoConstraints = false
        let text = NSStackView(views: [headline, sub])
        text.orientation = .vertical
        text.alignment = .centerX
        text.spacing = 2

        let plate = FillView(Palette.paper)
        let column = NSStackView(views: [name, power, text])
        column.orientation = .vertical
        column.alignment = .centerX
        column.spacing = 0
        column.setCustomSpacing(8, after: name)
        column.setCustomSpacing(10, after: power) // the power view carries a 6pt hover ring
        column.edgeInsets = NSEdgeInsets(top: 22, left: pad, bottom: 22, right: pad)
        column.translatesAutoresizingMaskIntoConstraints = false
        plate.addSubview(column)
        plate.addSubview(minimize)

        // Bar: fixed height, everything centred on one line.
        let bar = FillView(Palette.ink)
        agentsRow.orientation = .horizontal
        agentsRow.spacing = 18
        agentsRow.alignment = .centerY
        dashboard.isBordered = false
        dashboard.imagePosition = .imageTrailing
        dashboard.imageHugsTitle = true
        dashboard.focusRingType = .default
        let barRow = NSStackView(views: [agentsRow, NSView(), dashboard])
        barRow.alignment = .centerY
        barRow.distribution = .fill
        barRow.translatesAutoresizingMaskIntoConstraints = false
        bar.addSubview(barRow)

        let root = NSStackView(views: [plate, bar])
        root.orientation = .vertical
        root.spacing = 0
        root.alignment = .width
        NSLayoutConstraint.activate([
            root.widthAnchor.constraint(equalToConstant: 320),
            plate.widthAnchor.constraint(equalTo: root.widthAnchor), bar.widthAnchor.constraint(equalTo: root.widthAnchor),
            column.leadingAnchor.constraint(equalTo: plate.leadingAnchor), column.trailingAnchor.constraint(equalTo: plate.trailingAnchor),
            column.topAnchor.constraint(equalTo: plate.topAnchor), column.bottomAnchor.constraint(equalTo: plate.bottomAnchor),
            minimize.topAnchor.constraint(equalTo: plate.topAnchor, constant: 10),
            minimize.trailingAnchor.constraint(equalTo: plate.trailingAnchor, constant: -10),
            minimize.widthAnchor.constraint(equalToConstant: 24), minimize.heightAnchor.constraint(equalToConstant: 24),
            name.widthAnchor.constraint(equalToConstant: 240),
            headline.widthAnchor.constraint(equalToConstant: 280), sub.widthAnchor.constraint(equalToConstant: 280),
            bar.heightAnchor.constraint(equalToConstant: 44),
            barRow.leadingAnchor.constraint(equalTo: bar.leadingAnchor, constant: pad),
            barRow.trailingAnchor.constraint(equalTo: bar.trailingAnchor, constant: -pad),
            barRow.centerYAnchor.constraint(equalTo: bar.centerYAnchor),
            power.widthAnchor.constraint(equalToConstant: 124), power.heightAnchor.constraint(equalToConstant: 124),
        ])
        view = root
    }

    func render(state: GatewayState, rssBytes: Int?, agents: [AgentState], dashboardTarget: AnyObject, dashboardAction: Selector) {
        let on = state == .running
        power.on = on || state == .stopping
        power.busy = state == .starting || state == .stopping
        switch state {
        case .stopped:
            headline.stringValue = "Stopped"; sub.stringValue = "Press to start the gateway"
        case .starting:
            headline.stringValue = "Starting…"; sub.stringValue = "Building and launching \(host)"
        case .stopping:
            headline.stringValue = "Stopping…"; sub.stringValue = "Running agents are cancelled"
        case .running:
            headline.stringValue = "Running"
            sub.stringValue = agents.contains(where: \.ready) || agents.isEmpty
                ? (rssBytes.map { "\(host) · \(Int((Double($0) / 1_048_576).rounded())) MB" } ?? host)
                : "No agent logged in · see Dashboard"
        }

        agentsRow.arrangedSubviews.forEach { $0.removeFromSuperview() }
        for a in agents {
            let dot = FillView(a.ready ? (on ? Palette.yellow : Palette.dotIdle) : Palette.dotOff)
            dot.layer?.cornerRadius = 3
            dot.translatesAutoresizingMaskIntoConstraints = false
            dot.widthAnchor.constraint(equalToConstant: 6).isActive = true
            dot.heightAnchor.constraint(equalToConstant: 6).isActive = true
            let name = label(a.name, font: Fonts.body(12.5), color: a.ready ? Palette.cream : Palette.muted)
            let item = NSStackView(views: [dot, name])
            item.spacing = 7
            item.alignment = .centerY
            item.toolTip = a.ready ? "\(a.name) is ready"
                : "\(a.name) is not installed or not logged in. Run `\(a.id == "codex" ? "codex login" : "claude auth login")` in a terminal."
            agentsRow.addArrangedSubview(item)
        }

        dashboard.attributedTitle = NSAttributedString(string: "Dashboard", attributes: [.font: Fonts.body(12.5), .foregroundColor: Palette.yellow])
        dashboard.image = NSImage(systemSymbolName: "arrow.up.right", accessibilityDescription: nil)?
            .withSymbolConfiguration(.init(pointSize: 10, weight: .semibold))
        dashboard.contentTintColor = Palette.yellow
        dashboard.alphaValue = on ? 1 : 0.4
        dashboard.isEnabled = on
        dashboard.target = dashboardTarget
        dashboard.action = dashboardAction
    }
}

// MARK: - App

final class App: NSObject, NSApplicationDelegate {
    let statusItem = NSStatusBar.system.statusItem(withLength: NSStatusItem.squareLength)
    let popover = NSPopover()
    let plate = PlateController()
    var server: Process?
    var state: GatewayState = .stopped
    var rss: Int?
    var agents = [AgentState(id: "claude", name: "Claude", ready: true), AgentState(id: "codex", name: "Codex", ready: false)]
    var poll: Timer?

    func applicationDidFinishLaunching(_ n: Notification) {
        Fonts.register()
        if let b = statusItem.button {
            let icon = NSImage(size: NSSize(width: 18, height: 18), flipped: true) { r in
                drawLogo(in: r.insetBy(dx: 0.5, dy: 0.5), color: .black)
                return true
            }
            icon.isTemplate = true
            icon.accessibilityDescription = "Agent Cranny"
            b.image = icon
            b.target = self
            b.action = #selector(statusClicked)
            b.sendAction(on: [.leftMouseUp, .rightMouseUp])
        }
        popover.contentViewController = plate
        // Stays up until minimized (–) or the menu-bar icon is clicked; never quits the app.
        popover.behavior = .applicationDefined
        plate.minimize.target = self
        plate.minimize.action = #selector(minimizePopover)
        popover.appearance = NSAppearance(named: .aqua)
        plate.power.onPress = { [weak self] in self?.togglePower() }
        render()
        refresh()
        poll = Timer.scheduledTimer(withTimeInterval: 2, repeats: true) { [weak self] _ in self?.refresh() }
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.3) { [weak self] in self?.showPopover() }
    }

    func applicationWillTerminate(_ n: Notification) { server?.terminate() }

    @objc func statusClicked() {
        if NSApp.currentEvent?.type == .rightMouseUp {
            let menu = NSMenu()
            menu.addItem(withTitle: state == .running ? "Open dashboard" : "Open dashboard (gateway stopped)", action: #selector(openDashboard), keyEquivalent: "").target = self
            menu.addItem(.separator())
            menu.addItem(withTitle: "Quit Agent Cranny", action: #selector(NSApplication.terminate(_:)), keyEquivalent: "q")
            statusItem.menu = menu
            statusItem.button?.performClick(nil)
            statusItem.menu = nil
        } else if popover.isShown {
            popover.performClose(nil)
        } else {
            showPopover()
        }
    }

    @objc func minimizePopover() { popover.performClose(nil) }

    func showPopover() {
        guard let b = statusItem.button else { return }
        popover.show(relativeTo: b.bounds, of: b, preferredEdge: .minY)
        NSApp.activate(ignoringOtherApps: true)
    }

    func togglePower() {
        switch state {
        case .running: stop()
        case .stopped: start()
        case .starting, .stopping: break
        }
    }

    func start() {
        let p = Process()
        // Interactive login shell so cargo/npm/claude are on PATH (GUI apps get a bare PATH):
        // -l alone skips ~/.zshrc, which is where Homebrew and nvm are commonly set up.
        p.executableURL = URL(fileURLWithPath: "/bin/zsh")
        p.arguments = ["-ilc", "exec ./agentcranny start"]
        p.standardInput = FileHandle.nullDevice
        p.currentDirectoryURL = URL(fileURLWithPath: repoRoot)
        let logDir = NSHomeDirectory() + "/.agentcranny"
        try? FileManager.default.createDirectory(atPath: logDir, withIntermediateDirectories: true)
        let log = logDir + "/launcher.log"
        FileManager.default.createFile(atPath: log, contents: nil)
        let fh = FileHandle(forWritingAtPath: log)
        p.standardOutput = fh
        p.standardError = fh
        p.terminationHandler = { [weak self] _ in
            DispatchQueue.main.async {
                guard let self else { return }
                self.server = nil
                self.state = .stopped
                self.rss = nil
                self.render()
            }
        }
        do {
            try p.run()
            server = p
            state = .starting
        } catch {
            NSSound.beep()
        }
        render()
    }

    func stop() {
        state = .stopping
        render()
        if let p = server, p.isRunning {
            p.terminate()
            return
        }
        // A gateway started elsewhere (terminal, another launcher): stop it by the pid it reports.
        getJSON("v1/metrics", auth: true) { [weak self] json in
            if let pid = ((json as? [String: Any])?["gateway"] as? [String: Any])?["pid"] as? Int, pid > 0 {
                kill(pid_t(pid), SIGTERM)
            } else {
                NSSound.beep()
                self?.state = .running
                self?.render()
            }
        }
    }

    /// Polls /health, then gateway memory and agent login state while it is up.
    func refresh() {
        getJSON("health", auth: false) { [weak self] json in
            guard let self else { return }
            let up = (json as? [String: Any])?["status"] as? String == "ok"
            switch (self.state, up) {
            case (.stopping, true): break
            case (_, true): self.state = .running
            case (.starting, false): if self.server == nil { self.state = .stopped }
            case (_, false): self.state = self.server?.isRunning == true ? .starting : .stopped
            }
            if !up { self.rss = nil }
            self.render()
            guard up else { return }
            getJSON("v1/metrics", auth: true) { json in
                self.rss = ((json as? [String: Any])?["gateway"] as? [String: Any])?["rss_bytes"] as? Int
                self.render()
            }
            getJSON("v1/agents", auth: true) { json in
                guard let list = json as? [[String: Any]] else { return }
                self.agents = list.compactMap { a in
                    guard let id = a["id"] as? String else { return nil }
                    let ready = (a["available"] as? Bool ?? false) && (a["authenticated"] as? Bool) != false
                    return AgentState(id: id, name: id.prefix(1).uppercased() + id.dropFirst(), ready: ready)
                }
                self.render()
            }
        }
    }

    func render() {
        plate.loadViewIfNeeded()
        plate.render(state: state, rssBytes: rss, agents: agents, dashboardTarget: self, dashboardAction: #selector(openDashboard))
        statusItem.button?.appearsDisabled = state != .running
    }

    @objc func openDashboard() {
        popover.performClose(nil)
        NSWorkspace.shared.open(URL(string: "http://\(host)/#token=\(readToken())")!)
    }
}

/// Renders the app icon: yellow logo on a black rounded square, as in the design.
func renderIcon(to path: String) {
    let size: CGFloat = 1024
    let img = NSImage(size: NSSize(width: size, height: size), flipped: true) { r in
        let tile = r.insetBy(dx: 100, dy: 100)
        panelInk.setFill()
        NSBezierPath(roundedRect: tile, xRadius: 185, yRadius: 185).fill()
        drawLogo(in: tile.insetBy(dx: 170, dy: 170), color: logoYellow)
        return true
    }
    guard let tiff = img.tiffRepresentation, let rep = NSBitmapImageRep(data: tiff),
          let png = rep.representation(using: .png, properties: [:]) else { exit(1) }
    try? png.write(to: URL(fileURLWithPath: path))
}

let args = CommandLine.arguments
if let i = args.firstIndex(of: "--render-icon"), i + 1 < args.count {
    renderIcon(to: args[i + 1])
    exit(0)
}
let app = NSApplication.shared
let delegate = App()
app.delegate = delegate
app.setActivationPolicy(.accessory)
app.run()
