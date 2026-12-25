using System.Globalization;
using System.Runtime.InteropServices;
// Process identity is captured before native startup and preserved over reexec.
// PDEATHSIG follows a forking thread, which can end while its process is alive.
internal sealed class ParentLifetime:IDisposable
{
    private readonly Timer timer;
    private readonly int parent;
    private readonly long birth;
    public ParentLifetime(Action stop,string[] arguments)
    {
        int parentIndex=Array.IndexOf(arguments,"--parent-pid");
        int startIndex=Array.IndexOf(arguments,"--parent-start");
        parent=parentIndex<0?getppid():int.Parse(arguments[parentIndex+1],CultureInfo.InvariantCulture);
        birth=startIndex<0?ServiceOwnership.Birth(parent):long.Parse(arguments[startIndex+1],CultureInfo.InvariantCulture);
        if(parent<=1||ServiceOwnership.Birth(parent)!=birth)throw new IOException("creator process disappeared");
        timer=new Timer(_=>{try{if(ServiceOwnership.Birth(parent)!=birth)stop();}catch(IOException){stop();}catch(UnauthorizedAccessException){stop();}},null,200,200);
    }
    public string[] WithArguments(string[] args)=>Array.IndexOf(args,"--parent-pid")>=0?args:[..args,"--parent-pid",parent.ToString(CultureInfo.InvariantCulture),"--parent-start",birth.ToString(CultureInfo.InvariantCulture)];
    public void Dispose()=>timer.Dispose();
    [DllImport("libc")]private static extern int getppid();
}
