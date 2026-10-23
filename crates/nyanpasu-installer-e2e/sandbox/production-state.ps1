# Loaded only after production.ps1 verifies the Sandbox account and mappings.
Add-Type @'
using System;
using System.Collections.Generic;
using System.Runtime.InteropServices;
using System.Threading;
using System.Threading.Tasks;
using System.IO;
public static class ProductionState {
    [StructLayout(LayoutKind.Sequential)] struct Option { public uint id; public IntPtr value; }
    [StructLayout(LayoutKind.Sequential)] struct Options { public uint size; public IntPtr connection; public uint count; public uint error; public IntPtr options; }
    [DllImport("wininet.dll", SetLastError=true)] static extern bool InternetQueryOptionW(IntPtr h, uint id, ref Options options, ref uint len);
    [DllImport("wininet.dll", SetLastError=true)] static extern bool InternetSetOptionW(IntPtr h, uint id, IntPtr data, uint len);
    [DllImport("kernel32.dll")] static extern IntPtr GlobalFree(IntPtr data);
    public sealed class Proxy { public uint flags; public string server; public string pac; }
    public static Proxy Read() {
        int stride = Marshal.SizeOf(typeof(Option));
        IntPtr buffer = Marshal.AllocHGlobal(stride*3);
        uint[] ids = {1,2,4};
        for(int i=0;i<3;i++) Marshal.StructureToPtr(new Option{id=ids[i],value=IntPtr.Zero}, IntPtr.Add(buffer,i*stride),false);
        Options list = new Options{size=(uint)Marshal.SizeOf(typeof(Options)),count=3,options=buffer};
        uint len=list.size;
        try {
            if(!InternetQueryOptionW(IntPtr.Zero,75,ref list,ref len)) throw new System.ComponentModel.Win32Exception();
            Option flags=(Option)Marshal.PtrToStructure(buffer,typeof(Option));
            Option server=(Option)Marshal.PtrToStructure(IntPtr.Add(buffer,stride),typeof(Option));
            Option pac=(Option)Marshal.PtrToStructure(IntPtr.Add(buffer,stride*2),typeof(Option));
            try { return new Proxy{flags=(uint)flags.value.ToInt64(),server=Marshal.PtrToStringUni(server.value)??"",pac=Marshal.PtrToStringUni(pac.value)??""}; }
            finally { if(server.value!=IntPtr.Zero) GlobalFree(server.value); if(pac.value!=IntPtr.Zero) GlobalFree(pac.value); }
        } finally { Marshal.FreeHGlobal(buffer); }
    }
    public static void Set(uint flags,string server) {
        int stride=Marshal.SizeOf(typeof(Option));
        IntPtr text=Marshal.StringToHGlobalUni(server), buffer=Marshal.AllocHGlobal(stride*2), data=Marshal.AllocHGlobal(Marshal.SizeOf(typeof(Options)));
        try {
            Marshal.StructureToPtr(new Option{id=1,value=(IntPtr)flags},buffer,false);
            Marshal.StructureToPtr(new Option{id=2,value=text},IntPtr.Add(buffer,stride),false);
            Options list=new Options{size=(uint)Marshal.SizeOf(typeof(Options)),count=2,options=buffer};
            Marshal.StructureToPtr(list,data,false);
            if(!InternetSetOptionW(IntPtr.Zero,75,data,list.size)) throw new System.ComponentModel.Win32Exception();
            foreach(uint id in new uint[]{39,95,37}) if(!InternetSetOptionW(IntPtr.Zero,id,IntPtr.Zero,0)) throw new System.ComponentModel.Win32Exception();
        } finally { Marshal.FreeHGlobal(text);Marshal.FreeHGlobal(buffer);Marshal.FreeHGlobal(data); }
    }
    public sealed class Watcher : IDisposable {
        bool stop; Task task; public readonly List<string> Lines=new List<string>();
        public Watcher(string path) { task=Task.Run(()=> { string last=""; while(!Volatile.Read(ref stop)) { Proxy p=Read(); string v=p.flags+"\t"+p.server+"\t"+p.pac; if(v!=last) { Lines.Add(DateTime.UtcNow.ToString("o")+"\t"+v); File.WriteAllLines(path,Lines);last=v; } Thread.Sleep(10); } }); }
        public void Dispose() { Volatile.Write(ref stop,true);task.Wait(); }
    }
}
'@
function Proxy-Snapshot([string]$Name) { [ProductionState]::Read() | ConvertTo-Json | Out-File -Encoding utf8 "C:\e2e-output\$Name.json" }
