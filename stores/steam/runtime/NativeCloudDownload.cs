using System.Net;

internal static class NativeCloudDownload
{
    public static bool IsAuthorityHeader(string name, string value, Uri uri)
    {
        if (!name.Equals("Host", StringComparison.OrdinalIgnoreCase)) return false;
        if (value != uri.Host) throw new CloudFailure("cloud_download_invalid");
        return true;
    }
    // Use TLS even when the authenticated provider response advertises legacy HTTP.
    // Never change the provider or fall back to plaintext on failure.
    public static Uri Uri(bool httpsHint, string host, string path)
    {
        if (host.Length is 0 or > 253 || !host.Contains('.') || host.Contains(':') || host.Contains('/')
            || host.Any(c => !char.IsAsciiLetterOrDigit(c) && c is not ('.' or '-'))
            || host.Split('.').Any(label => label.Length is 0 or > 63 || label[0] == '-' || label[^1] == '-')
            || IPAddress.TryParse(host, out _))
            throw new CloudFailure("cloud_download_malformed_host");
        if (path.Length > 16_384 || !path.StartsWith('/') || path.Any(char.IsControl)
            || !System.Uri.TryCreate("https://" + host + path, UriKind.Absolute, out Uri? uri)
            || uri.UserInfo != "" || uri.Host != host || uri.Port != 443)
            throw new CloudFailure("cloud_download_malformed_path");
        // The authenticated CM response authorizes this DNS authority for this
        // account/app/file. The transport pins a public address at connection time.
        return uri;
    }
}
