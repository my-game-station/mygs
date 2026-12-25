// Event data is reduced to fixed state/codes. Never retain Valve payloads or tokens.
internal sealed class NativeSessionEvents
{
    private int disconnected;
    private int elsewhere;
    private string lastEvent = "starting";
    public bool Available => Volatile.Read(ref disconnected) == 0;
    public bool PlayingElsewhere => Volatile.Read(ref elsewhere) != 0;
    public string LastEvent => Volatile.Read(ref lastEvent);
    public void Connected()
    {
        Volatile.Write(ref disconnected, 0);
        Volatile.Write(ref lastEvent, "connected");
    }
    public void Disconnected(uint result)
    {
        Volatile.Write(ref disconnected, 1);
        string code = CoreSignIn.FromResult(result);
        if (code == "signin_session_conflict") Volatile.Write(ref elsewhere, 1);
        Volatile.Write(ref lastEvent, code);
    }
    public void Playing(bool blocked)
    {
        if (blocked || Available) Volatile.Write(ref elsewhere, blocked ? 1 : 0);
        if (blocked) Volatile.Write(ref lastEvent, "playing_elsewhere");
    }
}
