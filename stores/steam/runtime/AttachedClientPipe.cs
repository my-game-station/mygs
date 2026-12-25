using OpenSteamworks;
using OpenSteamworks.Data;

/// <summary>Releases only our IPC handles. Never invokes the SDK's global shutdown path.</summary>
internal sealed class AttachedClientPipe : IDisposable
{
    private readonly ISteamClient client;
    private readonly HSteamPipe pipe;
    private readonly HSteamUser user;
    private readonly Action checkOwner;
    private bool disposed;

    public AttachedClientPipe(ISteamClient client, Action checkOwner)
    {
        this.client = client; this.checkOwner = checkOwner;
        // The pinned SDK exposes these public properties on SteamClient but omits them from ISteamClient.
        // Its Dispose also calls BShutdownIfAllPipesClosed, which an attachment must never request.
        pipe = client.GetType().GetProperty("Pipe")?.GetValue(client) is HSteamPipe foundPipe
            ? foundPipe : throw new CloudFailure("official_client_pipe_unverified");
        user = client.GetType().GetProperty("User")?.GetValue(client) is HSteamUser foundUser
            ? foundUser : throw new CloudFailure("official_client_pipe_unverified");
        if (pipe == 0 || user == 0 || !client.IsCrossProcess)
            throw new CloudFailure("official_client_pipe_unverified");
    }

    public void Dispose()
    {
        if (disposed) return;
        disposed = true;
        client.CallbackManager.Dispose();
        try { checkOwner(); } catch { return; }
        client.IClientEngine.ReleaseUser(pipe, user);
        client.IClientEngine.BReleaseSteamPipe(pipe);
        // The helper exits immediately afterward; the OS unloads the local stub without global shutdown.
    }
}
