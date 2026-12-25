// Fixed protocol vocabulary. Unexpected exception text/reasons are never output.
internal static class ProtocolSafety
{
    private static readonly HashSet<string> Allowed = new(StringComparer.Ordinal)
    {
        "cloud_setup_unavailable", "unsupported_platform", "invalid_arguments", "runtime_layout_invalid", "runtime_version_mismatch",
        "managed_home_must_be_separate", "steam_core_busy", "steam_service_port_busy", "steam_instance_running",
        "steam_runtime_query_failed", "steam_service_start_failed", "steam_service_start_timeout", "global_instance_failed",
        "protocol_channel_failed", "environment_setup_failed", "invalid_request", "unsupported_operation",
        "signin_credentials_rejected", "signin_account_mismatch", "signin_rate_limited", "signin_timeout",
        "signin_unavailable", "signin_session_conflict", "signin_account_restricted", "signin_cancelled", "signin_connect_stalled",
        "official_client_version_unsupported", "official_client_not_running", "official_client_mapping_unverified",
        "official_client_library_unverified", "official_client_replaced", "official_client_xdg_mapping_unverified",
        "official_client_attach_environment_invalid", "official_client_install_mapping_unverified",
        "official_client_not_remote", "official_client_attach_forbidden", "attached_client_auth_owned_by_steam",
    };
    // The core's own path-free check lines, written straight to a descriptor (its stderr file, opened
    // O_APPEND) with write(2), so they land after Valve's output and before the reply that names the refusal.
    public static TextWriter DiagnosticWriter(int descriptor) => TextWriter.Synchronized(new DescriptorWriter(descriptor));
    private sealed class DescriptorWriter(int descriptor) : TextWriter
    {
        public override System.Text.Encoding Encoding => System.Text.Encoding.UTF8;
        public override void Write(char value) => Write(value.ToString());
        public override void WriteLine(string? value) => Write(value + "\n");
        public override void Write(string? value)
        {
            byte[] bytes = new System.Text.UTF8Encoding(false).GetBytes(value ?? "");
            for (int done = 0; done < bytes.Length;)
            {
                nint count = write(descriptor, ref bytes[done], bytes.Length - done);
                if (count <= 0) return; // Diagnostics never fail the operation they describe.
                done += (int)count;
            }
        }
        [System.Runtime.InteropServices.DllImport("libc", SetLastError = true)]
        private static extern nint write(int fd, ref byte buffer, nint count);
    }
    public static string FailureType(Exception failure) => failure switch {
        CloudDiagnosticFailure diagnostic => diagnostic.Kind,
        System.IO.InvalidDataException => "compression",
        System.Net.Http.HttpRequestException request => request.HttpRequestError switch {
            System.Net.Http.HttpRequestError.NameResolutionError => "http_dns",
            System.Net.Http.HttpRequestError.SecureConnectionError => "http_tls",
            System.Net.Http.HttpRequestError.ConnectionError => "http_connection",
            System.Net.Http.HttpRequestError.ProxyTunnelError => "http_proxy",
            System.Net.Http.HttpRequestError.HttpProtocolError => "http_protocol",
            System.Net.Http.HttpRequestError.ResponseEnded => "http_truncated",
            _ => "http",
        },
        System.Security.Authentication.AuthenticationException => "tls",
        System.Security.Cryptography.CryptographicException => "crypto",
        System.Net.Sockets.SocketException socket => socket.SocketErrorCode switch {
            System.Net.Sockets.SocketError.NetworkUnreachable or System.Net.Sockets.SocketError.HostUnreachable => "socket_unreachable",
            System.Net.Sockets.SocketError.ConnectionRefused => "socket_refused",
            System.Net.Sockets.SocketError.TimedOut => "socket_timeout",
            System.Net.Sockets.SocketError.ConnectionReset => "socket_reset",
            _ => "socket",
        },
        NotImplementedException or NotSupportedException => "binding",
        NullReferenceException => "state",
        CloudFailure cloud => cloud.Reason switch {
            "cloud_download_app_mismatch" or "cloud_download_app_omitted" or "cloud_download_deleted"
            or "cloud_download_encrypted" or "cloud_download_raw_size_mismatch" or "cloud_download_too_large"
            or "cloud_download_hash_omitted" or "cloud_download_hash_mismatch"
            or "cloud_snapshot_changed" or "cloud_download_host_unverified" or "cloud_download_invalid"
            or "cloud_download_malformed_host" or "cloud_download_malformed_path" or "cloud_download_provider_unverified"
            or "cloud_download_failed" or "cloud_snapshot_request_failed" or "cloud_snapshot_incomplete"
            or "cloud_rules_unavailable" or "cloud_path_unverified" or "cloud_root_unverified"
                => cloud.Reason,
            _ => "cloud",
        },
        ArgumentException => "argument", InvalidOperationException => "state",
        TypeLoadException or MissingMethodException => "binding",
        DllNotFoundException or BadImageFormatException => "library",
        IOException => "io", UnauthorizedAccessException => "permissions",
        OperationCanceledException => "cancelled", TimeoutException => "timeout",
        _ => "unexpected",
    };
    public static string ErrorCode(string? candidate, string fallback)
        => candidate != null && Allowed.Contains(candidate) ? candidate : fallback;
}
