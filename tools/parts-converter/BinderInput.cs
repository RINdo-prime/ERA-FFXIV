using SoulsFormats;

namespace PartsConverter;

public sealed class BinderInput
{
    private readonly string? path;
    private readonly byte[]? data;

    private BinderInput(string path) => this.path = path;
    private BinderInput(byte[] data) => this.data = data;

    public bool Exists => data is not null || File.Exists(path);

    public BND4 Read() => data is not null ? BND4.Read(data) : BND4.Read(path!);

    public static implicit operator BinderInput(string path) => new(path);
    public static implicit operator BinderInput(byte[] data) => new(data);
}
