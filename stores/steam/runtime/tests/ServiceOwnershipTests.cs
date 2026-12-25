using System.Diagnostics;
using System.Net;
using System.Net.Sockets;
internal static class ServiceOwnershipTests
{
 public static int Run()
 {
  if(!OperatingSystem.IsLinux())return 0;
  using TcpListener listener=new(IPAddress.Loopback,0);listener.Start();int port=((IPEndPoint)listener.LocalEndpoint).Port;
  long birth=ServiceOwnership.Birth(Environment.ProcessId);
  if(!ServiceOwnership.ListenerBelongsTo(Environment.ProcessId,birth,port))throw new Exception("Owned listener not identified");
  using Process other=Process.Start(new ProcessStartInfo("/bin/sleep","30"){UseShellExecute=false})!;
  try{if(ServiceOwnership.ListenerBelongsTo(other.Id,ServiceOwnership.Birth(other.Id),port))throw new Exception("Foreign listener accepted");}
  finally{other.Kill();other.WaitForExit();}
  string root=Path.Combine(Path.GetTempPath(),"mygs-core-global-"+Guid.NewGuid().ToString("N"));Directory.CreateDirectory(root);File.SetUnixFileMode(root,UnixFileMode.UserRead|UnixFileMode.UserWrite|UnixFileMode.UserExecute);
  try{using(FileStream first=ServiceOwnership.AcquireGlobalLock(root)){bool blocked=false;try{using var second=ServiceOwnership.AcquireGlobalLock(root);}catch(IOException){blocked=true;}if(!blocked)throw new Exception("Concurrent core did not retain global lock");
    ProcessStartInfo check=new("/usr/bin/python3"){UseShellExecute=false};check.ArgumentList.Add("-c");check.ArgumentList.Add("import fcntl,sys; f=open(sys.argv[1], 'r+'); fcntl.flock(f, fcntl.LOCK_EX|fcntl.LOCK_NB)");check.ArgumentList.Add(Path.Combine(root,"mygs-steam-core.lock"));check.RedirectStandardError=true;
    using Process kernel=Process.Start(check)!;kernel.WaitForExit();if(kernel.ExitCode==0)throw new Exception("Native lock did not exclude Rust/Python flock callers");
   }using var released=ServiceOwnership.AcquireGlobalLock(root);}
  finally{Directory.Delete(root,true);}
  Console.WriteLine("PASS native service listener and lifetime lock ownership");return 3;
 }
}
