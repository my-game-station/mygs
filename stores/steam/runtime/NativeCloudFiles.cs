using System.Globalization;
using System.IO.Compression;
using System.Net;
using OpenSteamClient.Logging;
using OpenSteamworks;
using OpenSteamworks.Data;
using OpenSteamworks.Data.Enums;
using OpenSteamworks.KeyValue.Deserializers;
using OpenSteamworks.KeyValue.ObjectGraph;
using OpenSteamworks.Messaging;
using OpenSteamworks.Messaging.SharedConnection.Extensions;
using OpenSteamworks.Protobuf;

// MIT OpenSteamworks 1.2.2 supplies the CM transport and protobuf schemas. All remote operations here are reads.
internal sealed class NativeCloudFiles(ISteamClient client, CloudBinding binding, Action? checkAttachment = null) : ICloudVersionReader, IDisposable
{
    private Connection? connection;
    private readonly HttpClient http = new(new SocketsHttpHandler
    {
        AllowAutoRedirect = false, UseCookies = false, UseProxy = false,
        AutomaticDecompression = DecompressionMethods.None,
        ConnectTimeout = TimeSpan.FromSeconds(10),
        ConnectCallback = CloudDownloadTransport.Connect,
    }) { Timeout = Timeout.InfiniteTimeSpan };

    private async Task<TResponse> Call<TRequest, TResponse>(string name, TRequest body, CancellationToken token)
        where TRequest : Google.Protobuf.IMessage<TRequest>, new()
        where TResponse : Google.Protobuf.IMessage<TResponse>, new()
    {
        VerifyAccount();
        connection ??= client.AllocateSharedConnection(new SilentLoggerFactory());
        connection.Transport.AllowRewrite = true;
        var response = await connection.SendServiceMethod<TResponse>(new ProtoMsg<TRequest>(body, name))
            .WaitAsync(TimeSpan.FromSeconds(15), token);
        VerifyAccount();
        if (response.Header.Eresult != (int)EResult.OK) throw new CloudFailure("cloud_snapshot_request_failed");
        if (response.Header.HasSteamid && response.Header.Steamid != 0
            && response.Header.Steamid.ToString(CultureInfo.InvariantCulture) != binding.SteamId)
            throw new CloudFailure("account_mismatch");
        return response.Body;
    }

    private void VerifyAccount()
    {
        checkAttachment?.Invoke();
        if (!client.UserHelper.Online || client.UserHelper.SteamID.SteamID64.ToString(CultureInfo.InvariantCulture) != binding.SteamId)
            throw new CloudFailure("account_mismatch");
    }

    public async Task<CloudFileSet> List(CancellationToken token)
    {
        var response = await Call<CCloud_GetAppFileChangelist_Request, CCloud_GetAppFileChangelist_Response>(
            "Cloud.GetAppFileChangelist#1", new() { Appid = binding.AppId, SyncedChangeNumber = 0 }, token);
        if (response.IsOnlyDelta || !response.HasCurrentChangeNumber || response.Files.Count > CloudArchive.MaxFiles)
            throw new CloudFailure("cloud_snapshot_incomplete");
        List<CloudFile> files = [];
        ulong saved = 0;
        foreach (var file in response.Files)
        {
            string prefix = "";
            if (file.HasPathPrefixIndex || response.PathPrefixes.Count != 0)
            {
                if (file.PathPrefixIndex >= response.PathPrefixes.Count) throw new CloudFailure("cloud_snapshot_incomplete");
                prefix = response.PathPrefixes[(int)file.PathPrefixIndex];
            }
            if (file.PersistState is not (ECloudStoragePersistState.Persisted or ECloudStoragePersistState.Deleted))
                throw new CloudFailure("cloud_snapshot_incomplete");
            bool deleted = file.PersistState == ECloudStoragePersistState.Deleted;
            files.Add(new(prefix + file.FileName, deleted ? 0 : file.RawFileSize,
                deleted ? "" : Convert.ToHexString(file.ShaFile.ToByteArray()), deleted));
            if (!deleted && file.HasTimeStamp) saved = Math.Max(saved, file.TimeStamp);
        }
        CloudFileSet result = new(response.CurrentChangeNumber.ToString(CultureInfo.InvariantCulture), files,
            CloudComparison.Saved(saved));
        CloudArchive.Validate(result); return result;
    }

    public async Task Copy(CloudFile file, Stream destination, CancellationToken token)
    {
        var response = await Call<CCloud_ClientFileDownload_Request, CCloud_ClientFileDownload_Response>(
            "Cloud.ClientFileDownload#1", new() { Appid = binding.AppId, Filename = file.Name }, token);
        if (response.Appid != binding.AppId)
            throw new CloudFailure(response.HasAppid ? "cloud_download_app_mismatch" : "cloud_download_app_omitted");
        if (response.IsExplicitDelete) throw new CloudFailure("cloud_download_deleted");
        if (response.Encrypted) throw new CloudFailure("cloud_download_encrypted");
        if (response.RawFileSize != file.Size) throw new CloudFailure("cloud_download_raw_size_mismatch");
        if (response.FileSize > CloudArchive.MaxFileBytes) throw new CloudFailure("cloud_download_too_large");
        if (!Convert.ToHexString(response.ShaFile.ToByteArray()).Equals(file.Sha1, StringComparison.OrdinalIgnoreCase))
            throw new CloudFailure(response.ShaFile.Length == 0 ? "cloud_download_hash_omitted" : "cloud_download_hash_mismatch");
        Uri uri = DownloadUri(response.UseHttps, response.UrlHost, response.UrlPath);
        using HttpRequestMessage request = new(HttpMethod.Get, uri);
        if (response.RequestHeaders.Count > 32) throw new CloudFailure("cloud_download_invalid");
        foreach (var header in response.RequestHeaders)
        {
            if (NativeCloudDownload.IsAuthorityHeader(header.Name, header.Value, uri)) continue;
            if (header.Name.Length > 128 || header.Value.Length > 8192 || header.Value.Any(c => c is '\r' or '\n')
                || header.Name.ToLowerInvariant() is "authorization" or "cookie" or "proxy-authorization"
                || !request.Headers.TryAddWithoutValidation(header.Name, header.Value))
                throw new CloudFailure("cloud_download_invalid");
        }
        using HttpResponseMessage result = await http.SendAsync(request, HttpCompletionOption.ResponseHeadersRead, token);
        if (result.StatusCode != HttpStatusCode.OK || result.Content.Headers.ContentLength is long size && size != response.FileSize)
            throw new CloudFailure("cloud_download_failed");
        await using Stream input = await result.Content.ReadAsStreamAsync(token);
        // Buffer only the bounded wire body. Decompression is still bounded by the archive's checked writer.
        using MemoryStream wire = new((int)response.FileSize);
        byte[] buffer = new byte[64 * 1024];
        int count;
        while ((count = await input.ReadAsync(buffer, token)) != 0)
        {
            if (wire.Length + count > response.FileSize) throw new CloudFailure("cloud_download_invalid");
            await wire.WriteAsync(buffer.AsMemory(0, count), token);
        }
        if (wire.Length != response.FileSize) throw new CloudFailure("cloud_download_failed");
        wire.Position = 0;
        await CloudDownloadDecoder.Copy(wire, destination, response.FileSize, response.RawFileSize, token);
        VerifyAccount();
    }

    internal static Uri DownloadUri(bool https, string host, string path)
        => NativeCloudDownload.Uri(https, host, path);

    public void Dispose() { connection?.Dispose(); http.Dispose(); }

    internal static IReadOnlyList<CloudLocalRule> LocalRules(ISteamClient client, CloudBinding binding, string steamRoot)
    {
        KVObject ufs = ReadUfs(client, binding.AppId);
        List<CloudSaveRule> saves = [];
        foreach (KVObject rule in ufs.GetChild("savefiles")?.Children ?? [])
        {
            if (saves.Count >= 128) throw new CloudFailure("cloud_rules_unavailable");
            string[] platforms = (rule.GetChild("platforms")?.Children ?? [])
                .Select(p => p.GetValueAsString()).ToArray();
            saves.Add(new(Value(rule, "root"), Value(rule, "path"), Value(rule, "pattern"), Value(rule, "recursive"), platforms, Value(rule, "siblings")));
        }
        return CloudMapping.NativeRules(binding, steamRoot, saves, (ufs.GetChild("rootoverrides")?.Children ?? [])
            .Select(rule => new CloudRootOverride(Value(rule, "os"), Value(rule, "oscompare"), Value(rule, "root"),
                Value(rule, "useinstead"), Value(rule, "addpath"),
                (rule.GetChild("pathtransforms")?.Children ?? [])
                    .Select(t => (Value(t, "find"), Value(t, "replace"))).ToArray())).ToArray());
    }

    internal static (bool Known, bool Declared) CloudDeclaration(ISteamClient client, uint app)
    {
        try {
            int length = client.IClientApps.GetAppDataSection((AppId_t)app, EAppInfoSection.Ufs, null, 0, false);
            if (length == 0) return (true, false);
            if (length < 0) return (false, false);
            KVObject ufs = ReadUfs(client, app);
            return (true, ufs.Children.Any());
        } catch { return (false, false); }
    }

    internal static object UfsEvidence(ISteamClient client, uint app)
    {
        try {
            KVObject ufs = ReadUfs(client, app);
            return new { available = true, empty = !ufs.Children.Any(), hasQuota = ufs.GetChild("quota") != null,
                hasSaveRules = ufs.GetChild("savefiles")?.Children.Any() == true };
        } catch { return new { available = false }; }
    }

    private static KVObject ReadUfs(ISteamClient client, uint app)
    {
        // Bound appinfo before allocation. Missing appinfo does not mean that no Auto-Cloud roots exist.
        int length = client.IClientApps.GetAppDataSection((AppId_t)app, EAppInfoSection.Ufs, null, 0, false);
        if (length <= 0 || length > 1024 * 1024) throw new CloudFailure("cloud_rules_unavailable");
        byte[] data = new byte[length];
        if (client.IClientApps.GetAppDataSection((AppId_t)app, EAppInfoSection.Ufs, data, length, false) != length)
            throw new CloudFailure("cloud_rules_unavailable");
        using MemoryStream stream = new(data);
        KVObject ufs = KVBinaryDeserializer.Deserialize(stream);
        if (!ufs.Name.Equals("ufs", StringComparison.OrdinalIgnoreCase))
            throw new CloudFailure("cloud_rules_unavailable");
        return ufs;
    }

    /// Compatibility tools Steam offers, from app 891390's extended/compat_tools (the data Steam's own
    /// tool list comes from), so MyGS needs none of the removed GetAvailableCompatTools* methods.
    internal static IReadOnlyList<(string Name, uint AppId)> CompatTools(ISteamClient client)
    {
        const uint Tools = 891390;
        int length = client.IClientApps.GetAppDataSection((AppId_t)Tools, EAppInfoSection.Extended, null, 0, false);
        if (length <= 0 || length > 1024 * 1024) return [];
        byte[] data = new byte[length];
        if (client.IClientApps.GetAppDataSection((AppId_t)Tools, EAppInfoSection.Extended, data, length, false) != length) return [];
        using MemoryStream stream = new(data);
        return CompatTools(KVBinaryDeserializer.Deserialize(stream));
    }

    internal static IReadOnlyList<(string Name, uint AppId)> CompatTools(KVObject extended)
        => (extended.GetChild("compat_tools")?.Children ?? [])
            .Select(tool => (tool.Name, AppId: uint.TryParse(Value(tool, "appid"), out uint id) ? id : 0))
            .Where(tool => tool.AppId != 0 && tool.Name.Length is > 0 and <= 128
                && tool.Name.All(c => char.IsAsciiLetterOrDigit(c) || c is '_' or '-' or '.')).Take(256).ToList();

    private static string Value(KVObject value, string name) => value.GetChild(name)?.GetValueAsString() ?? "";
    private sealed class SilentLogger : ILogger { public void Write(LogLevel level, string data) { } }
    private sealed class SilentLoggerFactory : ILoggerFactory { public ILogger CreateLogger(string name) => new SilentLogger(); }
}
