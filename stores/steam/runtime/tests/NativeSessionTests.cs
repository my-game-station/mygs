using System.Text.Json;
internal static class NativeSessionTests
{
    public static int Run()
    {
        NativeSessionEvents events = new(); events.Connected(); events.Playing(true);
        if (!events.Available || !events.PlayingElsewhere || events.LastEvent != "playing_elsewhere")
            throw new Exception("Playing session handoff was not observed");
        events.Playing(false);
        if (events.PlayingElsewhere) throw new Exception("Stopped playing state was not observed");
        events.Disconnected(34); events.Playing(false);
        if (events.Available || !events.PlayingElsewhere || events.LastEvent != "signin_session_conflict")
            throw new Exception("Replaced session was silently resumed");
        const string canary = "NATIVE_ERROR_CANARY_PRIVATE_0123456789";
        string payload = JsonSerializer.Serialize(new { error = ProtocolSafety.ErrorCode(canary, "runtime_operation_failed") });
        if (payload.Contains(canary, StringComparison.Ordinal) || !payload.Contains("runtime_operation_failed", StringComparison.Ordinal))
            throw new Exception("Unexpected native error escaped the allowlist");
        if (ProtocolSafety.ErrorCode("signin_timeout", "runtime_operation_failed") != "signin_timeout")
            throw new Exception("A classified transient failure was hidden");
        // The host starts another core on exactly this code; any other one fails the start.
        if (ProtocolSafety.ErrorCode("signin_connect_stalled", "runtime_operation_failed") != "signin_connect_stalled")
            throw new Exception("A stalled connection reached the host as an unknown failure");
        Console.WriteLine("PASS session handoff status and native error-output canary"); return 5;
    }
}
