# MyNav and the Streamscope highlight socket, version 1

MyGS sets `MYGS_STREAMSCOPE_HIGHLIGHT_SOCKET` to a pathname shorter than 108
bytes in a private game directory (0700). For streams, `mynav.sock` lives in
the private media graph's runtime directory. The graph owner removes the
directory at teardown. Streamscope listens there on an
AF_UNIX stream socket. MyGS connects, retries during startup and writes UTF-8
JSON objects terminated by LF. Each line replaces the entire display state.

```json
{"version":1,"window":{"title":"Launcher","width":790,"height":445,"client":{"x":3,"y":30,"width":784,"height":412}},"boxes":[{"kind":"target","x":16,"y":48,"width":160,"height":32}]}
{"version":1,"window":{"title":"Launcher","width":790,"height":445},"boxes":[]}
```

Window dimensions and rectangles use physical pixels relative to the outer
window's top left. Streamscope matches the focused window and scales the
rectangles with it. An empty list or disconnection clears the overlay.
The optional `client` rectangle gives the client origin relative to the outer
window and its size in physical pixels. Streamscope keeps the latest state
across focus changes and subtracts the client origin for a client-only
surface. The pinned build requires an exact outer or client size match.
Streamscope `be6b42a2` also accepts a menu above the client and a scaled
surface within 0.5% of the closest aspect ratio. The helper resends on a
foreground change. Until the update arrives, a different window with matching
geometry can briefly show the old selection. The socket has no shared window ID.

A change of the reported Win32 HWND clears the previous rectangles. The host drops
superseded frames under backpressure and resends the latest on reconnect.
The helper's HWND stays on the host. See [protocol 2](PROTOCOL.md).

Forward up to 32 valid boxes with positive dimensions and coordinates and sizes
within one million pixels. Malformed lines clear the previous state.
