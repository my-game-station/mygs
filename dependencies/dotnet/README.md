# .NET 10 SDK

Builds the Steam core (`stores/steam/runtime`). `fetch.py` downloads the pinned SDK once from
Microsoft, checks its published SHA-512 and unpacks it into the main checkout's
`local/dotnet-sdk/<version>/` (git-ignored), shared by every worktree. `package_steam_core.py`
uses it unless `DOTNET` names another SDK. End users never need it.

To move to a newer SDK, take the version and SHA-512 from
`https://builds.dotnet.microsoft.com/dotnet/release-metadata/10.0/releases.json`, keeping its
runtime equal to `RuntimeFrameworkVersion` in `MygsSteamRuntime.csproj`.
