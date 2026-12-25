// Stable protocol codes, not exception text or credentials, cross the private pipe.
internal static class CoreSignIn
{
    public static string FromResult(uint result) => result switch
    {
        5 or 77 or 126 => "signin_credentials_rejected",
        6 or 34 or 49 or 50 => "signin_session_conflict",
        25 or 84 or 87 => "signin_rate_limited",
        15 or 17 or 43 or 63 or 69 or 72 or 73 or 74 or 82 or 85 or 118 => "signin_account_restricted",
        16 => "signin_timeout",
        _ => "signin_unavailable",
    };
    // No connection, service unavailable, try another server: Steam cannot be reached, so
    // cached credentials may sign in offline. Every other failure is a real answer from Steam.
    public static bool AllowsOffline(uint result) => result is 3 or 20 or 48;
}
