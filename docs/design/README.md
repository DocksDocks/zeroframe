# Design notes

[Architecture](../architecture.md) describes the current application, including the Windows interfaces,
change journal, and undo model. The implementation and tests are the source of truth for shipped behavior.

The desktop app uses WPF and WebView2 for its React interface. The app and CLI share the same host and engine.
The service, automatic game sessions, and temporary display layout planning are not part of the portable release.
