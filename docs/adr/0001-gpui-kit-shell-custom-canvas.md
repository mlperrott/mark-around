# gpui-kit for the app shell, core GPUI for the document canvas

We build the application shell (windows, tabs, file tree, dialogs, Ribbon widgets, palettes) on gpui-kit, pinned to an exact version and upgraded deliberately. The document canvas (Live Preview, Source Mode, table grid) is a custom GPUI `Element` that depends only on core GPUI APIs, not on gpui-kit's editor or input types. gpui-kit gives us a large head start (components, AccessKit glue, a headless test harness), but it releases weekly, pins its own GPUI snapshot and is maintained by a third party. Keeping the engine off its internals means a breaking change or abandonment costs us the shell, not the editor.

## Considered Options

- **Raw GPUI everywhere**: maximum control, but we would rebuild dozens of commodity components.
- **Fork `gpui-kit-markdown-editor` (`BlockEditorModel`)**: rejected. It is block-based, about a month old, has no source-offset mapping, and its documented save behavior (dropping empty paragraphs, changing list tightness) breaks our lossless-save policy (ADR-0002). It remains useful as reference code.
