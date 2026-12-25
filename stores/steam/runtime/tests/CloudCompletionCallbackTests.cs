using System.Buffers.Binary;

internal static class CloudCompletionCallbackTests
{
    public static int Run()
    {
        int passed = 0;
        void Check(string name, Action test) { test(); Console.WriteLine("PASS " + name); passed++; }
        byte[] Payload(uint app, int result, int count) {
            byte[] data = new byte[12]; BinaryPrimitives.WriteUInt32LittleEndian(data, app);
            BinaryPrimitives.WriteInt32LittleEndian(data.AsSpan(4), result); BinaryPrimitives.WriteInt32LittleEndian(data.AsSpan(8), count); return data;
        }
        Check("native upload callback decodes exact app/result/count", () => {
            var value = CloudCompletionCallback.Decode(1250002, Payload(620, 1, 0));
            if (value == null || value.AppId != 620 || value.Result != 1 || value.FileCount != 0 || value.Direction != "upload" || !value.Succeeded) throw new Exception("Upload ABI mismatch");
        });
        Check("native download callback has download direction", () => {
            var value = CloudCompletionCallback.Decode(1250001, Payload(620, 1, 3));
            if (value == null || value.Direction != "download" || value.FileCount != 3 || !value.Succeeded) throw new Exception("Download ABI mismatch");
        });
        Check("failed native callback cannot acknowledge success", () => {
            var value = CloudCompletionCallback.Decode(1250002, Payload(620, 2, 0));
            if (value == null || value.Succeeded) throw new Exception("Failure became success");
        });
        Check("other callback IDs do not use pinned wire decoder", () => {
            foreach (int id in new[] { 1302, 1260002, 1250003 })
                if (CloudCompletionCallback.Decode(id, Payload(620, 1, 0)) != null) throw new Exception("Unverified callback accepted");
        });
        Check("wrong callback payload sizes are refused", () => {
            foreach (int size in new[] { 0, 8, 11, 13, 16 })
                if (CloudCompletionCallback.Decode(1250002, new byte[size]) != null) throw new Exception("Unverified callback size accepted");
        });
        Check("zero app and invalid result/count are refused", () => {
            foreach (byte[] data in new[] { Payload(0, 1, 0), Payload(620, -1, 0), Payload(620, 0, 0), Payload(620, 1, -1), Payload(620, 1, 4097) })
                if (CloudCompletionCallback.Decode(1250002, data) != null) throw new Exception("Invalid callback accepted");
        });
        return passed;
    }
}
