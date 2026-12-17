using System.Reflection;
using System.Runtime.InteropServices;
using Andre.Core;
using Andre.IO.VFS;
using SoulsFormats;

internal sealed class ErGameArchiveSource : IDisposable
{
    private static readonly object OodleLock = new();
    private static string? LoadedOodlePath;
    private static IntPtr LoadedOodleHandle;

    private readonly ArchiveBinderVirtualFileSystem _vfs;
    private readonly object _readLock = new();

    public string GameDir { get; }

    public ErGameArchiveSource(string gameDir)
    {
        GameDir = Path.GetFullPath(gameDir);
        if (!Directory.Exists(GameDir))
            throw new DirectoryNotFoundException($"Elden Ring Game directory not found: {GameDir}");

        EnsureOodleLoaded(GameDir);

        string prevCwd = Environment.CurrentDirectory;
        try
        {
            Environment.CurrentDirectory = AppContext.BaseDirectory;
            _vfs = ArchiveBinderVirtualFileSystem.FromGameFolder(GameDir, Game.ER);
        }
        finally
        {
            Environment.CurrentDirectory = prevCwd;
        }
    }

    public static void EnsureOodleLoaded(string gameDir)
    {
        string fullGameDir = Path.GetFullPath(gameDir);
        string oodlePath = Path.Combine(fullGameDir, "oo2core_6_win64.dll");
        if (!File.Exists(oodlePath))
            throw new FileNotFoundException($"Missing Elden Ring Oodle library: {oodlePath}");

        lock (OodleLock)
        {
            if (LoadedOodlePath != null)
            {
                if (!LoadedOodlePath.Equals(oodlePath, StringComparison.OrdinalIgnoreCase))
                    throw new InvalidOperationException(
                        $"Oodle already bound to '{LoadedOodlePath}', cannot rebind to '{oodlePath}'.");
                return;
            }

            IntPtr handle = NativeLibrary.Load(oodlePath);
            Assembly sfAsm = typeof(BND4).Assembly;
            NativeLibrary.SetDllImportResolver(sfAsm, (libraryName, _, _) =>
            {
                if (libraryName.Contains("oo2core_6", StringComparison.OrdinalIgnoreCase))
                    return handle;
                return IntPtr.Zero;
            });

            Type oodleType = sfAsm.GetType("SoulsFormats.Oodle")
                ?? throw new InvalidOperationException("SoulsFormats.Oodle type not found.");
            FieldInfo? existsField = oodleType.GetField(
                "Oodle6Exists",
                BindingFlags.Static | BindingFlags.Public | BindingFlags.NonPublic);
            existsField?.SetValue(null, true);

            LoadedOodleHandle = handle;
            LoadedOodlePath = oodlePath;
        }
    }

    public byte[] ReadRequiredFile(string vpath)
    {
        if (!TryReadFile(vpath, out var data))
            throw new FileNotFoundException($"Required vanilla archive entry not found in {GameDir}: {vpath}");
        return data;
    }

    public bool TryReadFile(string vpath, out byte[] data)
    {
        lock (_readLock)
        {
            if (_vfs.TryGetFile(vpath, out VirtualFile? vf) && vf != null)
            {
                data = vf.GetData().ToArray();
                return true;
            }
        }
        data = Array.Empty<byte>();
        return false;
    }

    public void Dispose()
    {
        _vfs.Dispose();
    }
}
