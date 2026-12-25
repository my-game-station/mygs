using System.Text.Json;

internal static class CloudCallbackDiagnosticsTests
{
    public static int Run()
    {
        int passed = 0;
        void Check(string name, Action test) { CloudCallbackDiagnostics.Clear(); test(); Console.WriteLine("PASS " + name); passed++; }
        Check("callback diagnostics accept numeric SDK header only", () => {
            CloudCallbackDiagnostics.Observe("Callbacks", "Received callback [ID: 1260002, param length: 12");
            var rows = CloudCallbackDiagnostics.Snapshot();
            if (rows.Count != 1 || rows[0].Id != 1260002 || rows[0].Length != 12) throw new Exception("Missing safe callback observation");
        });
        Check("legacy callback numeric header is observable without acknowledging it", () => {
            CloudCallbackDiagnostics.Observe("Callbacks", "Received callback [ID: 1302, param length: 12]");
            if (CloudCallbackDiagnostics.Snapshot().Single().Id != 1302) throw new Exception("Missing legacy observation");
        });
        Check("pinned logging extension newline preserves numeric callback evidence", () => {
            CloudCallbackDiagnostics.Observe("Callbacks", "Received callback [ID: 1302, param length: 12\r\n");
            if (CloudCallbackDiagnostics.Snapshot().Single().Id != 1302) throw new Exception("SDK logger newline discarded evidence");
        });
        Check("callback payload or token messages are discarded", () => {
            CloudCallbackDiagnostics.Observe("Callbacks", "Received callback [ID: 1260002, param length: 12, data: secret-token]");
            CloudCallbackDiagnostics.Observe("Callbacks", "secret-token Received callback [ID: 1302, param length: 12");
            CloudCallbackDiagnostics.Observe("Callbacks", "Received callback [ID: 1302, param length: 12] secret-token");
            string result = JsonSerializer.Serialize(CloudCallbackDiagnostics.Snapshot());
            if (CloudCallbackDiagnostics.Snapshot().Count != 0 || result.Contains("secret")) throw new Exception("Raw callback data escaped");
        });
        Check("other logger categories are discarded", () => {
            CloudCallbackDiagnostics.Observe("CallbackContent", "Received callback [ID: 1302, param length: 12]");
            if (CloudCallbackDiagnostics.Snapshot().Count != 0) throw new Exception("Wrong logger accepted");
        });
        Check("invalid callback numeric bounds are discarded", () => {
            foreach (string header in new[] { "Received callback [ID: -1, param length: 12]", "Received callback [ID: 2147483648, param length: 12]", "Received callback [ID: 1, param length: 1048577]" })
                CloudCallbackDiagnostics.Observe("Callbacks", header);
            if (CloudCallbackDiagnostics.Snapshot().Count != 0) throw new Exception("Invalid bounds accepted");
        });
        Check("callback diagnostic history is bounded", () => {
            for (int i = 0; i < 300; i++) CloudCallbackDiagnostics.Observe("Callbacks", "Received callback [ID: 1302, param length: 12]");
            var rows = CloudCallbackDiagnostics.Snapshot();
            if (rows.Count != 128 || rows[^1].Sequence != 300) throw new Exception("History not bounded");
        });
        Check("callback diagnostic snapshots are independent", () => {
            CloudCallbackDiagnostics.Observe("Callbacks", "Received callback [ID: 1302, param length: 12]");
            var rows = CloudCallbackDiagnostics.Snapshot(); CloudCallbackDiagnostics.Clear();
            if (rows.Count != 1 || CloudCallbackDiagnostics.Snapshot().Count != 0) throw new Exception("Snapshot changed");
        });
        CloudCallbackDiagnostics.Clear();
        return passed;
    }
}
