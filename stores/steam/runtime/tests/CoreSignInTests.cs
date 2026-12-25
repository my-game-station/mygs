internal static class CoreSignInTests
{
    public static int Run()
    {
        int passed=0;
        void Check(string expected,uint code){if(CoreSignIn.FromResult(code)!=expected)throw new Exception($"Incorrect failure class for {code}");passed++;}
        foreach(uint code in new uint[]{5,77,126})Check("signin_credentials_rejected",code);
        foreach(uint code in new uint[]{3,20,35,48,2})Check("signin_unavailable",code);
        foreach(uint code in new uint[]{25,84,87})Check("signin_rate_limited",code);
        Check("signin_timeout",16);Check("signin_account_restricted",43);Check("signin_session_conflict",6);
        // Only an unreachable Steam allows offline logon; a rejected, limited or conflicting session never does.
        foreach(uint code in new uint[]{3,20,48}){if(!CoreSignIn.AllowsOffline(code))throw new Exception($"Offline logon refused for {code}");passed++;}
        foreach(uint code in new uint[]{2,5,6,16,25,43,77,84}){if(CoreSignIn.AllowsOffline(code))throw new Exception($"Offline logon allowed for {code}");passed++;}
        Console.WriteLine("PASS native sign-in failure classes");return passed;
    }
}
