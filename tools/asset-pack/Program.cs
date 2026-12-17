// This mode only expands the self-contained runtime. It never reads either game.
if (args is ["--runtime-dir"])
{
    Console.WriteLine(AppContext.BaseDirectory);
    return 0;
}

// The launcher has checked the SHA-256 of each external dependency before this process.
// The single-file host cannot probe files omitted from its embedded bundle by itself.
System.Runtime.Loader.AssemblyLoadContext.Default.Resolving += (context, assembly) =>
{
    var name = assembly.Name;
    if (string.IsNullOrEmpty(name) || name != Path.GetFileName(name))
        return null;
    var path = Path.Combine(AppContext.BaseDirectory, name + ".dll");
    return File.Exists(path) ? context.LoadFromAssemblyPath(path) : null;
};
System.Runtime.Loader.AssemblyLoadContext.Default.ResolvingUnmanagedDll += (_, library) =>
{
    var file = library switch
    {
        "bhd5_decrypt_rust" or "bhd5_decrypt_rust.dll" => "bhd5_decrypt_rust.dll",
        "libzstd" or "libzstd.dll" => "libzstd.dll",
        _ => null
    };
    return file == null ? IntPtr.Zero :
        System.Runtime.InteropServices.NativeLibrary.Load(Path.Combine(AppContext.BaseDirectory, file));
};

if (args is ["--check-dependencies"])
{
    try
    {
        foreach (var name in new[] { "Andre.IO", "Andre.Formats", "Andre.SoulsFormats", "Havok.HKLib.Reflection", "Havok.HKLib.Serialization", "ZstdNet" })
            System.Reflection.Assembly.Load(name);
        foreach (var name in new[] { "libzstd.dll", "bhd5_decrypt_rust.dll" })
            System.Runtime.InteropServices.NativeLibrary.Free(
                System.Runtime.InteropServices.NativeLibrary.Load(Path.Combine(AppContext.BaseDirectory, name)));
    }
    catch (Exception ex)
    {
        Console.Error.WriteLine(ex.Message);
        return 1;
    }
    Console.WriteLine("Builder dependencies loaded.");
    return 0;
}

switch (args.FirstOrDefault())
{
    case "--cleanroom-rig":
    case "--cleanroom-templates":
    case "--cleanroom-build":
        return AnibndPackerCli.TryRunCleanroom(args) ? 0 : 1;
    case "build-w14a-parts":
        return PartsConverterCli.Run(args);
    default:
        Console.Error.WriteLine("Usage: era-asset-pack --cleanroom-rig <er-game> <rig-dir>");
        Console.Error.WriteLine("       era-asset-pack --cleanroom-templates <er-game>");
        Console.Error.WriteLine("       era-asset-pack --cleanroom-build <er-game> <clip-manifest> <overlay>");
        Console.Error.WriteLine("       era-asset-pack build-w14a-parts <er-game> <ffxiv-root> <empty-output> --rig-dir <rig-dir>");
        return 1;
}
