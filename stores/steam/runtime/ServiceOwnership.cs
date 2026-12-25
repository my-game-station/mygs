using System.Globalization;
using System.Runtime.InteropServices;

// Verify the TCP endpoint before the core is permitted to use it. A successful
// connect alone is not evidence that the service belongs to this helper.
internal static class ServiceOwnership
{
    internal static long Birth(int pid)
    {
        string stat=File.ReadAllText($"/proc/{pid}/stat");
        int end=stat.LastIndexOf(')');
        string[] fields=stat[(end+1)..].Split(' ',StringSplitOptions.RemoveEmptyEntries);
        if(fields.Length<20 || fields[0] is "Z" or "X")throw new IOException("service exited");
        return long.Parse(fields[19],CultureInfo.InvariantCulture);
    }
    internal static bool ListenerBelongsTo(int pid,long birth,int port)
    {
        try
        {
            if(Birth(pid)!=birth)return false;
            string portHex=port.ToString("X4",CultureInfo.InvariantCulture);
            HashSet<string> inodes=[];
            foreach(string line in File.ReadLines("/proc/net/tcp"))
            {
                string[] fields=line.Split(' ',StringSplitOptions.RemoveEmptyEntries);
                if(fields.Length>9 && fields[3]=="0A" && fields[1].EndsWith(":"+portHex,StringComparison.Ordinal)
                    && (fields[1].StartsWith("0100007F:",StringComparison.Ordinal)||fields[1].StartsWith("00000000:",StringComparison.Ordinal)))inodes.Add(fields[9]);
            }
            foreach(string fd in Directory.EnumerateFileSystemEntries($"/proc/{pid}/fd"))
            {
                string? target=new FileInfo(fd).LinkTarget;
                if(target?.StartsWith("socket:[",StringComparison.Ordinal)==true&&target.EndsWith(']')&&inodes.Contains(target[8..^1]))return Birth(pid)==birth;
            }
        }
        catch(IOException){}catch(UnauthorizedAccessException){}catch(FormatException){}
        return false;
    }
    internal static FileStream AcquireGlobalLock(string runtimeDirectory)
    {
        if(!OperatingSystem.IsLinux())throw new PlatformNotSupportedException();
        if(!Path.IsPathFullyQualified(runtimeDirectory)||new DirectoryInfo(runtimeDirectory).LinkTarget!=null)
            throw new IOException("private runtime directory unavailable");
        const UnixFileMode publicAccess=UnixFileMode.GroupRead|UnixFileMode.GroupWrite|UnixFileMode.GroupExecute|UnixFileMode.OtherRead|UnixFileMode.OtherWrite|UnixFileMode.OtherExecute;
        if((File.GetUnixFileMode(runtimeDirectory)&publicAccess)!=0 || statx(-100,runtimeDirectory,0,8,out Statx stat)!=0||stat.Uid!=geteuid())
            throw new IOException("private runtime directory unavailable");
        string path=Path.Combine(runtimeDirectory,"mygs-steam-core.lock");
        if(new FileInfo(path).LinkTarget!=null)throw new IOException("invalid global core lock");
        FileStream stream=new(path,FileMode.OpenOrCreate,FileAccess.ReadWrite,FileShare.None);
        File.SetUnixFileMode(path,UnixFileMode.UserRead|UnixFileMode.UserWrite);return stream;
    }
    [StructLayout(LayoutKind.Explicit,Size=256)]private struct Statx{[FieldOffset(20)]public uint Uid;}
    [DllImport("libc")]private static extern uint geteuid();
    [DllImport("libc",SetLastError=true)]private static extern int statx(int fd,string path,int flags,uint mask,out Statx value);
}
