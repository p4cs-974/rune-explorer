// Rune Explorer Finder Sync extension.
//
// Adds "Open in Rune Explorer" for a folder and "Reveal in Rune Explorer" for a file to
// Finder's main right-click menu. The sandboxed extension only builds a runeexplorer:// URL
// and hands it to the main app through Launch Services; the app does the navigation or
// reveal. Built without Xcode by scripts/bundle.sh.

import AppKit
import FinderSync

final class FinderSync: FIFinderSync {
    override init() {
        super.init()
        // Watch the whole file system so the items appear in every Finder window. Must be set
        // when the extension starts. (Mounted volumes are separate file systems, so /Volumes
        // is not covered.)
        FIFinderSyncController.default().directoryURLs = [URL(fileURLWithPath: "/", isDirectory: true)]
    }

    override func menu(for menuKind: FIMenuKind) -> NSMenu {
        let menu = NSMenu(title: "")
        guard menuKind == .contextualMenuForItems else { return menu }
        let items = selectedItems()
        guard let item = items.first else { return menu }
        if items.count == 1 && isFolder(item) {
            menu.addItem(withTitle: "Open in Rune Explorer",
                         action: #selector(openFolder(_:)), keyEquivalent: "")
        } else {
            menu.addItem(withTitle: "Reveal in Rune Explorer",
                         action: #selector(revealItem(_:)), keyEquivalent: "")
        }
        return menu
    }

    @objc private func openFolder(_ sender: AnyObject?) {
        send("open")
    }

    @objc private func revealItem(_ sender: AnyObject?) {
        send("reveal")
    }

    // The items the menu was built for: the Finder selection, else the Control-clicked item.
    // Both controller methods are valid only inside menu(for:) and its menu actions.
    private func selectedItems() -> [URL] {
        let controller = FIFinderSyncController.default()
        if let selected = controller.selectedItemURLs(), !selected.isEmpty {
            return selected
        }
        if let target = controller.targetedURL() {
            return [target]
        }
        return []
    }

    private func isFolder(_ url: URL) -> Bool {
        if url.hasDirectoryPath { return true }
        guard let values = try? url.resourceValues(forKeys: [.isDirectoryKey]) else { return false }
        return values.isDirectory ?? false
    }

    // Hands the first selected item to the main app as runeexplorer://<action>?path=<path>.
    private func send(_ action: String) {
        guard let item = selectedItems().first else { return }
        // Encode the query ourselves: URLQueryItem leaves '&', '=' and '+' unencoded, which
        // would truncate a path like "/tmp/a&b" in Rune's parser.
        let allowed = CharacterSet.alphanumerics.union(CharacterSet(charactersIn: "/-._~"))
        guard let path = item.path.addingPercentEncoding(withAllowedCharacters: allowed) else { return }
        var components = URLComponents()
        components.scheme = "runeexplorer"
        components.host = action
        components.percentEncodedQuery = "path=" + path
        guard let url = components.url else { return }
        _ = NSWorkspace.shared.open(url)
    }
}
