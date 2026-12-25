using System.Reflection;
using OpenSteamworks;
using OpenSteamworks.Helpers;

/// The client had no connection to Steam within the limit the host gave.
internal sealed class NotConnectedException : Exception;

/// Token sign-in that does not depend on OpenSteamworks' guessed PostLogonState_t layout.
/// Valve's client 1792618285 still logs on ("LogOnResponse OK") but that callback's bytes no
/// longer read connectedToCMs and hasAppInfo as 1, so LogOnWithToken never completes. Steam's
/// own state answers instead: logged on, then the account's licences loaded (what hasAppInfo
/// meant), or a short wait for an account with none. Failure callbacks still end the wait.
internal static class CoreLogOn
{
    private static readonly TimeSpan LicenceWait = TimeSpan.FromSeconds(10);

    /// With a connectLimit, a client still without a connection to Steam then ends the wait:
    /// nothing was sent, so the host may start a new core. Valve's client otherwise waits 15 s
    /// for a server that does not answer.
    public static async Task WithToken(ISteamClient client, string account, string token, TimeSpan limit, TimeSpan? connectLimit, CancellationToken stop)
    {
        DateTime started = DateTime.UtcNow;
        Task login = client.UserHelper.LogOnWithToken(account, token);
        DateTime deadline = DateTime.UtcNow + limit;
        DateTime? loggedOnAt = null;
        while (!login.IsCompleted)
        {
            if (DateTime.UtcNow >= deadline) throw new TimeoutException();
            if (client.UserHelper.LoggedIn)
            {
                loggedOnAt ??= DateTime.UtcNow;
                if (client.UserHelper.GetSubscribedApps().Any() || DateTime.UtcNow - loggedOnAt >= LicenceWait)
                {
                    FinishPendingLogin(client.UserHelper);
                    break;
                }
            }
            else if (connectLimit != null && DateTime.UtcNow - started >= connectLimit)
            {
                if (!client.IClientUser.BConnected()) throw new NotConnectedException();
                connectLimit = null; // Connected: the sign-in is under way and never cut here.
            }
            await Task.Delay(250, stop);
        }
        await login; // a failure callback's EResultException, or done
    }

    // Completes OpenSteamworks' own wait so its login state clears and a later sign-in works.
    // OpenSteamworks is pinned to 1.2.2 (MygsSteamRuntime.csproj); its private field name is stable there.
    private static void FinishPendingLogin(UserHelper helper) =>
        (typeof(UserHelper).GetField("loginTcs", BindingFlags.NonPublic | BindingFlags.Instance)?.GetValue(helper)
            as TaskCompletionSource)?.TrySetResult();
}
