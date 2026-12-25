using System.Globalization;
using System.Text.RegularExpressions;

// Private numeric-only evidence. Never retain SDK messages or callback payload bytes.
internal static class CloudCallbackDiagnostics
{
    internal sealed record Observation(long Sequence, int Id, int Length);
    private static readonly object Gate = new();
    private static readonly Queue<Observation> Recent = new();
    private static long sequence;
    private static readonly Regex Header = new(@"\AReceived callback \[ID: ([0-9]{1,10}), param length: ([0-9]{1,10})\]?\z",
        RegexOptions.CultureInvariant | RegexOptions.NonBacktracking);

    public static void Observe(string category, string message)
    {
        if (category != "Callbacks" || message.Length > 120) return;
        // OpenSteamClient.Logging 1.0.3 appends its line terminator before ILogger.Write.
        message = message.TrimEnd('\r', '\n');
        Match match = Header.Match(message);
        if (!match.Success
            || !int.TryParse(match.Groups[1].Value, NumberStyles.None, CultureInfo.InvariantCulture, out int id)
            || !int.TryParse(match.Groups[2].Value, NumberStyles.None, CultureInfo.InvariantCulture, out int length)
            || length > 1024 * 1024) return;
        lock (Gate)
        {
            Recent.Enqueue(new(++sequence, id, length));
            while (Recent.Count > 128) Recent.Dequeue();
        }
    }

    public static void Clear()
    {
        lock (Gate) { Recent.Clear(); sequence = 0; }
    }

    public static IReadOnlyList<Observation> Snapshot()
    {
        lock (Gate) return Recent.ToArray();
    }
}
