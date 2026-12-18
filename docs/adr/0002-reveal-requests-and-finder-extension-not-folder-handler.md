# Take over reveal requests and Finder's right-click menu, not folder opening

Rune Explorer becomes the Default File Viewer through the `NSFileViewer` default, so "Show in Finder" and "Reveal" requests from other apps open it, and adds its actions to Finder's main right-click menu through a Finder Extension. It does not register as the handler for opening folders (`public.folder`): macOS 26.4 and later reject that with error -50 (seen on 27.0.1 through 27.2.1), so `open .` and double-clicking a folder in other apps still go to Finder. We also rejected a helper that watches for Finder windows and redirects them, because it fights the OS and breaks without warning.

## Consequences

- The Finder Extension must be signed, sandboxed and approved once by the user in System Settings. Without a paid developer account it is signed with the project's persistent self-signed certificate, which keeps its identity stable across rebuilds.
- Open and Save windows in other apps stay untouched until the Dialog Helper, planned after v0.4.
