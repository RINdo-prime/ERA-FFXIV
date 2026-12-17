using System.Buffers.Binary;
using System.Text;

namespace PartsConverter;

public static class DdsEncoder
{
    public const byte TpfFormatDxt1 = 0x00;       // BC1_UNORM_SRGB opaque (DXGI 72)
    public const byte TpfFormatDxt1Alpha = 0x01;  // BC1_UNORM_SRGB 1-bit punch-through alpha (DXGI 72, matches vanilla BD_M_1360_a)
    public const byte TpfFormatBc4Unorm = 0x67;   // BC4_UNORM (DXGI 80)
    public const byte TpfFormatBc7Unorm = 0x6A;   // BC7_UNORM (DXGI 98)
    public const byte TpfFormatBc7Srgb = 0x6B;    // BC7_UNORM_SRGB (DXGI 99)

    private static readonly int[] Bc7Weights2 = [0, 21, 43, 64];
    private static readonly int[] Bc7Weights3 = [0, 9, 18, 27, 37, 46, 55, 64];
    private static readonly int[] Bc7Weights4 = [0, 4, 9, 13, 17, 21, 26, 30, 34, 38, 43, 47, 51, 55, 60, 64];

    private static readonly uint[] Bc7Part2 =
    [
        0x50505050, 0x40404040, 0x54545454, 0x54505040, 0x50404000, 0x55545450, 0x55545040, 0x54504000,
        0x50400000, 0x55555450, 0x55544000, 0x54400000, 0x55555440, 0x55550000, 0x55555500, 0x55000000,
        0x55150100, 0x00004054, 0x15010000, 0x00405054, 0x00004050, 0x15050100, 0x05010000, 0x40505054,
        0x00404050, 0x05010100, 0x14141414, 0x05141450, 0x01155440, 0x00555500, 0x15014054, 0x05414150,
        0x44444444, 0x55005500, 0x11441144, 0x05055050, 0x05500550, 0x11114444, 0x41144114, 0x44111144,
        0x15055054, 0x01055040, 0x05041050, 0x05455150, 0x14414114, 0x50050550, 0x41411414, 0x00141400,
        0x00041504, 0x00105410, 0x10541000, 0x04150400, 0x50410514, 0x41051450, 0x05415014, 0x14054150,
        0x41050514, 0x41505014, 0x40011554, 0x54150140, 0x50505500, 0x00555050, 0x15151010, 0x54540404,
    ];

    private static readonly byte[] Bc7Anchor2 =
    [
        15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15,
        15, 2, 8, 2, 2, 8, 8, 15, 2, 8, 2, 2, 8, 8, 2, 2,
        15, 15, 6, 8, 2, 8, 15, 15, 2, 8, 2, 2, 2, 15, 15, 6,
        6, 2, 6, 8, 15, 15, 2, 2, 15, 15, 15, 15, 15, 2, 2, 15,
    ];

    private static readonly uint[] Bc7Part3 =
    [
        0xAA685050, 0x6A5A5040, 0x5A5A4200, 0x5450A0A8, 0xA5A50000, 0xA0A05050, 0x5555A0A0, 0x5A5A5050,
        0xAA550000, 0xAA555500, 0xAAAA5500, 0x90909090, 0x94949494, 0xA4A4A4A4, 0xA9A59450, 0x2A0A4250,
        0xA5945040, 0x0A425054, 0xA5A5A500, 0x55A0A0A0, 0xA8A85454, 0x6A6A4040, 0xA4A45000, 0x1A1A0500,
        0x0050A4A4, 0xAAA59090, 0x14696914, 0x69691400, 0xA08585A0, 0xAA821414, 0x50A4A450, 0x6A5A0200,
        0xA9A58000, 0x5090A0A8, 0xA8A09050, 0x24242424, 0x00AA5500, 0x24924924, 0x24499224, 0x50A50A50,
        0x500AA550, 0xAAAA4444, 0x66660000, 0xA5A0A5A0, 0x50A050A0, 0x69286928, 0x44AAAA44, 0x66666600,
        0xAA444444, 0x54A854A8, 0x95809580, 0x96969600, 0xA85454A8, 0x80959580, 0xAA141414, 0x96960000,
        0xAAAA1414, 0xA05050A0, 0xA0A5A5A0, 0x96000000, 0x40804080, 0xA9A8A9A8, 0xAAAAAA44, 0x2A4A5254,
    ];

    private static readonly (byte A0, byte A1)[] Bc7Anchor3 =
    [
        (3, 15), (3, 8), (8, 15), (3, 15), (8, 15), (3, 15), (3, 15), (8, 15),
        (8, 15), (8, 15), (6, 15), (6, 15), (6, 15), (5, 15), (3, 15), (3, 8),
        (3, 15), (3, 8), (8, 15), (3, 15), (3, 15), (3, 8), (6, 15), (8, 10),
        (3, 5), (8, 15), (6, 8), (6, 10), (8, 15), (5, 15), (10, 15), (8, 15),
        (8, 15), (3, 15), (3, 15), (5, 10), (6, 10), (8, 10), (8, 9), (10, 15),
        (6, 15), (3, 15), (8, 15), (5, 15), (3, 15), (6, 15), (6, 15), (8, 15),
        (3, 15), (3, 15), (5, 15), (5, 15), (5, 15), (8, 15), (5, 15), (10, 15),
        (5, 15), (10, 15), (8, 15), (13, 15), (3, 15), (12, 15), (3, 15), (3, 8),
    ];

    private readonly record struct Bc7ModeSpec(
        int Subsets, int PartBits, int RotBits, int IdxModeBits,
        int ColBits, int AlphaBits, int EpPBits, int SharedPBits,
        int IdxBits, int Idx2Bits);

    private static readonly Bc7ModeSpec[] Bc7Modes =
    [
        new(3, 4, 0, 0, 4, 0, 1, 0, 3, 0),
        new(2, 6, 0, 0, 6, 0, 0, 1, 3, 0),
        new(3, 6, 0, 0, 5, 0, 0, 0, 2, 0),
        new(2, 6, 0, 0, 7, 0, 1, 0, 2, 0),
        new(1, 0, 2, 1, 5, 6, 0, 0, 2, 3),
        new(1, 0, 2, 0, 7, 8, 0, 0, 2, 2),
        new(1, 0, 0, 0, 7, 7, 1, 0, 4, 0),
        new(2, 6, 0, 0, 5, 5, 1, 0, 2, 0),
    ];

    public static (byte[] ddsBytes, byte mipCount, byte tpfFormat) EncodeAlbedoDds(
        ReadOnlySpan<byte> rgba, int width, int height, bool alphaCutout)
    {
        var mips = BuildRgbaMipChain(rgba, width, height, isSrgb: true, isNormal: false);
        int topLinearSize = Math.Max(1, (width + 3) / 4) * Math.Max(1, (height + 3) / 4) * 8;

        using var ms = new MemoryStream();
        // Vanilla ER WP_A_0550_a (0x00) and BD_M_1360_a / BD_M_1710_a / BD_M_1800_a (0x01) ALL use DX10 DXGI_FORMAT_BC1_UNORM_SRGB (72)!
        ms.Write(BuildDdsHeader(width, height, mips.Count, topLinearSize, "DX10", dxgiFormat: 72));

        Span<byte> tile = stackalloc byte[64];
        Span<byte> blk = stackalloc byte[8];
        foreach (var (mw, mh, mdata) in mips)
        {
            int bw = Math.Max(1, (mw + 3) / 4);
            int bh = Math.Max(1, (mh + 3) / 4);
            for (int by = 0; by < bh; by++)
            {
                for (int bx = 0; bx < bw; bx++)
                {
                    ExtractRgbaTile(mdata, mw, mh, bx * 4, by * 4, tile);
                    EncodeBc1Block(tile, blk, alphaCutout);
                    ms.Write(blk);
                }
            }
        }
        return (ms.ToArray(), (byte)mips.Count, alphaCutout ? TpfFormatDxt1Alpha : TpfFormatDxt1);
    }

    public static (byte[] ddsBytes, byte mipCount, byte tpfFormat) EncodeMetallicBc4Dds(
        ReadOnlySpan<byte> r8, int width, int height)
    {
        var mips = BuildR8MipChain(r8, width, height);
        int topLinearSize = Math.Max(1, (width + 3) / 4) * Math.Max(1, (height + 3) / 4) * 8;

        using var ms = new MemoryStream();
        ms.Write(BuildDdsHeader(width, height, mips.Count, topLinearSize, "DX10", dxgiFormat: 80)); // DXGI_FORMAT_BC4_UNORM = 80

        Span<byte> tile16 = stackalloc byte[16];
        Span<byte> blk8 = stackalloc byte[8];
        foreach (var (mw, mh, mdata) in mips)
        {
            int bw = Math.Max(1, (mw + 3) / 4);
            int bh = Math.Max(1, (mh + 3) / 4);
            for (int by = 0; by < bh; by++)
            {
                for (int bx = 0; bx < bw; bx++)
                {
                    for (int py = 0; py < 4; py++)
                    {
                        int sy = Math.Min(mh - 1, by * 4 + py);
                        for (int px = 0; px < 4; px++)
                        {
                            int sx = Math.Min(mw - 1, bx * 4 + px);
                            tile16[py * 4 + px] = mdata[sy * mw + sx];
                        }
                    }
                    EncodeBc4Block(tile16, blk8);
                    ms.Write(blk8);
                }
            }
        }
        return (ms.ToArray(), (byte)mips.Count, TpfFormatBc4Unorm);
    }

    public static (byte[] ddsBytes, byte mipCount, byte tpfFormat) EncodeNormalBc7Dds(
        ReadOnlySpan<byte> rgba, int width, int height) => EncodeBc7Dds(rgba, width, height, isNormal: true);

    internal static (byte[] ddsBytes, byte mipCount, byte tpfFormat) EncodeAlphaAlbedoDds(
        ReadOnlySpan<byte> rgba, int width, int height) => EncodeBc7Dds(rgba, width, height, isNormal: false);

    private static (byte[] ddsBytes, byte mipCount, byte tpfFormat) EncodeBc7Dds(
        ReadOnlySpan<byte> rgba, int width, int height, bool isNormal)
    {
        var mips = BuildRgbaMipChain(rgba, width, height, isSrgb: !isNormal, isNormal: isNormal);
        int topLinearSize = Math.Max(1, (width + 3) / 4) * Math.Max(1, (height + 3) / 4) * 16;

        using var ms = new MemoryStream();
        ms.Write(BuildDdsHeader(width, height, mips.Count, topLinearSize, "DX10", dxgiFormat: isNormal ? 98u : 99u));

        Span<byte> tile = stackalloc byte[64];
        Span<byte> blk16 = stackalloc byte[16];
        foreach (var (mw, mh, mdata) in mips)
        {
            int bw = Math.Max(1, (mw + 3) / 4);
            int bh = Math.Max(1, (mh + 3) / 4);
            for (int by = 0; by < bh; by++)
            {
                for (int bx = 0; bx < bw; bx++)
                {
                    ExtractRgbaTile(mdata, mw, mh, bx * 4, by * 4, tile);
                    EncodeBc7Mode6Block(tile, blk16);
                    ms.Write(blk16);
                }
            }
        }
        return (ms.ToArray(), (byte)mips.Count, isNormal ? TpfFormatBc7Unorm : TpfFormatBc7Srgb);
    }

    public static (byte[] rgbaDown, int dw, int dh) DownsampleRgba2x(ReadOnlySpan<byte> rgba, int w, int h, bool isNormal)
    {
        int dw = Math.Max(4, w / 2);
        int dh = Math.Max(4, h / 2);
        if (dw == w && dh == h) return (rgba.ToArray(), w, h);
        byte[] dst = DownsampleRgbaStep(rgba, w, h, dw, dh, isNormal);
        return (dst, dw, dh);
    }

    public static (byte[] r8Down, int dw, int dh) DownsampleR82x(ReadOnlySpan<byte> r8, int w, int h)
    {
        int dw = Math.Max(4, w / 2);
        int dh = Math.Max(4, h / 2);
        if (dw == w && dh == h) return (r8.ToArray(), w, h);
        byte[] dst = new byte[dw * dh];
        for (int y = 0; y < dh; y++)
        {
            int y0 = Math.Min(h - 1, y * 2);
            int y1 = Math.Min(h - 1, y * 2 + 1);
            for (int x = 0; x < dw; x++)
            {
                int x0 = Math.Min(w - 1, x * 2);
                int x1 = Math.Min(w - 1, x * 2 + 1);
                int sum = r8[y0 * w + x0] + r8[y0 * w + x1] + r8[y1 * w + x0] + r8[y1 * w + x1];
                dst[y * dw + x] = (byte)((sum + 2) >> 2);
            }
        }
        return (dst, dw, dh);
    }

    private static byte[] BuildDdsHeader(int width, int height, int mipCount, int linearSize, string fourCc, uint dxgiFormat)
    {
        bool isDx10 = fourCc == "DX10";
        byte[] hdr = new byte[isDx10 ? 148 : 128];
        Encoding.ASCII.GetBytes("DDS ").CopyTo(hdr, 0);
        BinaryPrimitives.WriteUInt32LittleEndian(hdr.AsSpan(4, 4), 124u);
        BinaryPrimitives.WriteUInt32LittleEndian(hdr.AsSpan(8, 4), 0x000A1007u); // CAPS|HEIGHT|WIDTH|PIXELFORMAT|MIPMAPCOUNT|LINEARSIZE
        BinaryPrimitives.WriteUInt32LittleEndian(hdr.AsSpan(12, 4), (uint)height);
        BinaryPrimitives.WriteUInt32LittleEndian(hdr.AsSpan(16, 4), (uint)width);
        BinaryPrimitives.WriteUInt32LittleEndian(hdr.AsSpan(20, 4), (uint)linearSize);
        BinaryPrimitives.WriteUInt32LittleEndian(hdr.AsSpan(28, 4), (uint)mipCount);

        BinaryPrimitives.WriteUInt32LittleEndian(hdr.AsSpan(76, 4), 32u); // ddspf.dwSize
        BinaryPrimitives.WriteUInt32LittleEndian(hdr.AsSpan(80, 4), 0x00000004u); // DDPF_FOURCC
        Encoding.ASCII.GetBytes(fourCc).CopyTo(hdr, 84);

        uint caps = mipCount > 1 ? 0x00401008u : 0x00001000u;
        BinaryPrimitives.WriteUInt32LittleEndian(hdr.AsSpan(108, 4), caps);

        if (isDx10)
        {
            BinaryPrimitives.WriteUInt32LittleEndian(hdr.AsSpan(128, 4), dxgiFormat);
            BinaryPrimitives.WriteUInt32LittleEndian(hdr.AsSpan(132, 4), 3u); // D3D10_RESOURCE_DIMENSION_TEXTURE2D
            BinaryPrimitives.WriteUInt32LittleEndian(hdr.AsSpan(136, 4), 0u);
            BinaryPrimitives.WriteUInt32LittleEndian(hdr.AsSpan(140, 4), 1u); // arraySize = 1
            BinaryPrimitives.WriteUInt32LittleEndian(hdr.AsSpan(144, 4), 0u);
        }
        return hdr;
    }

    private static void ExtractRgbaTile(ReadOnlySpan<byte> img, int w, int h, int x0, int y0, Span<byte> tile64)
    {
        for (int py = 0; py < 4; py++)
        {
            int sy = Math.Min(h - 1, y0 + py);
            for (int px = 0; px < 4; px++)
            {
                int sx = Math.Min(w - 1, x0 + px);
                int src = (sy * w + sx) * 4;
                int dst = (py * 4 + px) * 4;
                tile64[dst] = img[src];
                tile64[dst + 1] = img[src + 1];
                tile64[dst + 2] = img[src + 2];
                tile64[dst + 3] = img[src + 3];
            }
        }
    }

    private static List<(int w, int h, byte[] data)> BuildRgbaMipChain(
        ReadOnlySpan<byte> src, int width, int height, bool isSrgb, bool isNormal)
    {
        _ = isSrgb;
        var list = new List<(int w, int h, byte[] data)> { (width, height, src.ToArray()) };
        int cw = width, ch = height;
        byte[] cur = list[0].data;
        while (cw > 1 || ch > 1)
        {
            int nw = Math.Max(1, cw / 2);
            int nh = Math.Max(1, ch / 2);
            byte[] next = DownsampleRgbaStep(cur, cw, ch, nw, nh, isNormal);
            list.Add((nw, nh, next));
            cur = next;
            cw = nw;
            ch = nh;
        }
        return list;
    }

    private static byte[] DownsampleRgbaStep(ReadOnlySpan<byte> cur, int cw, int ch, int nw, int nh, bool isNormal)
    {
        byte[] next = new byte[nw * nh * 4];
        for (int y = 0; y < nh; y++)
        {
            int y0 = Math.Min(ch - 1, y * 2);
            int y1 = Math.Min(ch - 1, y * 2 + 1);
            for (int x = 0; x < nw; x++)
            {
                int x0 = Math.Min(cw - 1, x * 2);
                int x1 = Math.Min(cw - 1, x * 2 + 1);
                int i00 = (y0 * cw + x0) * 4;
                int i10 = (y0 * cw + x1) * 4;
                int i01 = (y1 * cw + x0) * 4;
                int i11 = (y1 * cw + x1) * 4;
                int di = (y * nw + x) * 4;

                if (isNormal)
                {
                    float nx = ((cur[i00] + cur[i10] + cur[i01] + cur[i11]) * 0.25f) / 127.5f - 1f;
                    float ny = ((cur[i00 + 1] + cur[i10 + 1] + cur[i01 + 1] + cur[i11 + 1]) * 0.25f) / 127.5f - 1f;
                    float nz = MathF.Sqrt(MathF.Max(0f, 1f - nx * nx - ny * ny));
                    float len = MathF.Sqrt(nx * nx + ny * ny + nz * nz);
                    if (len > 1e-5f) { nx /= len; ny /= len; }
                    next[di] = (byte)Math.Clamp((int)MathF.Round((nx * 0.5f + 0.5f) * 255f), 0, 255);
                    next[di + 1] = (byte)Math.Clamp((int)MathF.Round((ny * 0.5f + 0.5f) * 255f), 0, 255);
                }
                else
                {
                    next[di] = (byte)((cur[i00] + cur[i10] + cur[i01] + cur[i11] + 2) >> 2);
                    next[di + 1] = (byte)((cur[i00 + 1] + cur[i10 + 1] + cur[i01 + 1] + cur[i11 + 1] + 2) >> 2);
                }
                next[di + 2] = (byte)((cur[i00 + 2] + cur[i10 + 2] + cur[i01 + 2] + cur[i11 + 2] + 2) >> 2);
                next[di + 3] = (byte)((cur[i00 + 3] + cur[i10 + 3] + cur[i01 + 3] + cur[i11 + 3] + 2) >> 2);
            }
        }
        return next;
    }

    private static List<(int w, int h, byte[] data)> BuildR8MipChain(ReadOnlySpan<byte> src, int width, int height)
    {
        var list = new List<(int w, int h, byte[] data)> { (width, height, src.ToArray()) };
        int cw = width, ch = height;
        byte[] cur = list[0].data;
        while (cw > 1 || ch > 1)
        {
            int nw = Math.Max(1, cw / 2);
            int nh = Math.Max(1, ch / 2);
            byte[] next = new byte[nw * nh];
            for (int y = 0; y < nh; y++)
            {
                int y0 = Math.Min(ch - 1, y * 2);
                int y1 = Math.Min(ch - 1, y * 2 + 1);
                for (int x = 0; x < nw; x++)
                {
                    int x0 = Math.Min(cw - 1, x * 2);
                    int x1 = Math.Min(cw - 1, x * 2 + 1);
                    int s = cur[y0 * cw + x0] + cur[y0 * cw + x1] + cur[y1 * cw + x0] + cur[y1 * cw + x1];
                    next[y * nw + x] = (byte)((s + 2) >> 2);
                }
            }
            list.Add((nw, nh, next));
            cur = next;
            cw = nw;
            ch = nh;
        }
        return list;
    }

    private static void EncodeBc4Block(ReadOnlySpan<byte> v16, Span<byte> out8)
    {
        byte minV = 255, maxV = 0;
        for (int i = 0; i < 16; i++)
        {
            if (v16[i] < minV) minV = v16[i];
            if (v16[i] > maxV) maxV = v16[i];
        }
        if (maxV == minV)
        {
            out8.Clear();
            out8[0] = maxV;
            out8[1] = minV;
            return;
        }
        out8[0] = maxV;
        out8[1] = minV;
        Span<byte> pal = stackalloc byte[8];
        pal[0] = maxV;
        pal[1] = minV;
        for (int i = 1; i <= 6; i++)
            pal[i + 1] = (byte)(((7 - i) * maxV + i * minV + 3) / 7);

        ulong bits = 0;
        for (int p = 0; p < 16; p++)
        {
            int bestIdx = 0;
            int bestErr = int.MaxValue;
            int val = v16[p];
            for (int k = 0; k < 8; k++)
            {
                int err = Math.Abs(val - pal[k]);
                if (err < bestErr) { bestErr = err; bestIdx = k; }
            }
            bits |= (ulong)bestIdx << (3 * p);
        }
        for (int b = 0; b < 6; b++)
            out8[2 + b] = (byte)((bits >> (8 * b)) & 0xFF);
    }

    private static void EncodeBc1Block(ReadOnlySpan<byte> rgba64, Span<byte> out8, bool allow1BitAlpha)
    {
        static ushort Pack565(int r, int g, int b) =>
            (ushort)((((r * 31 + 127) / 255) << 11) | (((g * 63 + 127) / 255) << 5) | ((b * 31 + 127) / 255));
        static (int r, int g, int b) Unpack565(ushort c) =>
            ((((c >> 11) & 31) * 255 + 15) / 31, (((c >> 5) & 63) * 255 + 31) / 63, ((c & 31) * 255 + 15) / 31);

        bool hasTransparent = false;
        int opaqueCount = 0;
        int minR = 255, minG = 255, minB = 255;
        int maxR = 0, maxG = 0, maxB = 0;
        for (int i = 0; i < 16; i++)
        {
            if (allow1BitAlpha && rgba64[i * 4 + 3] < 128)
            {
                hasTransparent = true;
                continue;
            }
            opaqueCount++;
            int r = rgba64[i * 4], g = rgba64[i * 4 + 1], b = rgba64[i * 4 + 2];
            if (r < minR) minR = r; if (r > maxR) maxR = r;
            if (g < minG) minG = g; if (g > maxG) maxG = g;
            if (b < minB) minB = b; if (b > maxB) maxB = b;
        }

        if (hasTransparent)
        {
            if (opaqueCount == 0)
            {
                BinaryPrimitives.WriteUInt16LittleEndian(out8.Slice(0, 2), 0);
                BinaryPrimitives.WriteUInt16LittleEndian(out8.Slice(2, 2), 0);
                BinaryPrimitives.WriteUInt32LittleEndian(out8.Slice(4, 4), 0xFFFFFFFFu);
                return;
            }

            // 1-bit punch-through alpha mode requires c0 <= c1; index 3 = transparent (0,0,0,0)
            ushort a0 = Pack565(minR, minG, minB);
            ushort a1 = Pack565(maxR, maxG, maxB);
            if (a0 > a1) (a0, a1) = (a1, a0);
            var q0 = Unpack565(a0);
            var q1 = Unpack565(a1);
            Span<(int r, int g, int b)> apal =
            [
                q0,
                q1,
                ((q0.r + q1.r) / 2, (q0.g + q1.g) / 2, (q0.b + q1.b) / 2),
            ];
            uint aIdx = 0;
            for (int i = 0; i < 16; i++)
            {
                int bestIdx;
                if (rgba64[i * 4 + 3] < 128)
                {
                    bestIdx = 3;
                }
                else
                {
                    int r = rgba64[i * 4], g = rgba64[i * 4 + 1], b = rgba64[i * 4 + 2];
                    bestIdx = 0;
                    int bestErr = int.MaxValue;
                    for (int k = 0; k < 3; k++)
                    {
                        int dr = r - apal[k].r, dg = g - apal[k].g, db = b - apal[k].b;
                        int err = dr * dr + dg * dg + db * db;
                        if (err < bestErr) { bestErr = err; bestIdx = k; }
                    }
                }
                aIdx |= (uint)bestIdx << (2 * i);
            }
            BinaryPrimitives.WriteUInt16LittleEndian(out8.Slice(0, 2), a0);
            BinaryPrimitives.WriteUInt16LittleEndian(out8.Slice(2, 2), a1);
            BinaryPrimitives.WriteUInt32LittleEndian(out8.Slice(4, 4), aIdx);
            return;
        }

        // Standard 4-color opaque BC1 block (c0 > c1)
        int ir = (maxR - minR) >> 4, ig = (maxG - minG) >> 4, ib = (maxB - minB) >> 4;
        minR = Math.Clamp(minR + ir, 0, 255); maxR = Math.Clamp(maxR - ir, 0, 255);
        minG = Math.Clamp(minG + ig, 0, 255); maxG = Math.Clamp(maxG - ig, 0, 255);
        minB = Math.Clamp(minB + ib, 0, 255); maxB = Math.Clamp(maxB - ib, 0, 255);

        ushort c0 = Pack565(maxR, maxG, maxB);
        ushort c1 = Pack565(minR, minG, minB);
        if (c0 == c1)
        {
            BinaryPrimitives.WriteUInt16LittleEndian(out8.Slice(0, 2), c0);
            BinaryPrimitives.WriteUInt16LittleEndian(out8.Slice(2, 2), c1);
            BinaryPrimitives.WriteUInt32LittleEndian(out8.Slice(4, 4), 0u);
            return;
        }
        if (c0 < c1) (c0, c1) = (c1, c0);

        var p0 = Unpack565(c0);
        var p1 = Unpack565(c1);
        Span<(int r, int g, int b)> pal =
        [
            p0,
            p1,
            ((2 * p0.r + p1.r + 1) / 3, (2 * p0.g + p1.g + 1) / 3, (2 * p0.b + p1.b + 1) / 3),
            ((p0.r + 2 * p1.r + 1) / 3, (p0.g + 2 * p1.g + 1) / 3, (p0.b + 2 * p1.b + 1) / 3),
        ];

        uint indices = 0;
        for (int i = 0; i < 16; i++)
        {
            int r = rgba64[i * 4], g = rgba64[i * 4 + 1], b = rgba64[i * 4 + 2];
            int bestIdx = 0, bestErr = int.MaxValue;
            for (int k = 0; k < 4; k++)
            {
                int dr = r - pal[k].r, dg = g - pal[k].g, db = b - pal[k].b;
                int err = dr * dr + dg * dg + db * db;
                if (err < bestErr) { bestErr = err; bestIdx = k; }
            }
            indices |= (uint)bestIdx << (2 * i);
        }
        BinaryPrimitives.WriteUInt16LittleEndian(out8.Slice(0, 2), c0);
        BinaryPrimitives.WriteUInt16LittleEndian(out8.Slice(2, 2), c1);
        BinaryPrimitives.WriteUInt32LittleEndian(out8.Slice(4, 4), indices);
    }

    /// Encode a 4x4 RGBA8 block using DirectX BC7 Mode 6 (7-bit RGBA endpoints + 1 p-bit each + 4-bit indices).
    public static void EncodeBc7Mode6Block(ReadOnlySpan<byte> rgba64, Span<byte> out16)
    {
        Span<int> minC = [255, 255, 255, 255];
        Span<int> maxC = [0, 0, 0, 0];
        Span<int> sumC = [0, 0, 0, 0];
        for (int i = 0; i < 16; i++)
        {
            for (int c = 0; c < 4; c++)
            {
                int v = rgba64[i * 4 + c];
                if (v < minC[c]) minC[c] = v;
                if (v > maxC[c]) maxC[c] = v;
                sumC[c] += v;
            }
        }

        // Align endpoint polarity per channel along the dominant-variance channel (principal axis)
        int domC = 0, domSpan = -1;
        for (int c = 0; c < 4; c++)
        {
            int span = maxC[c] - minC[c];
            if (span > domSpan) { domSpan = span; domC = c; }
        }
        Span<int> startC = [minC[0], minC[1], minC[2], minC[3]];
        Span<int> endC = [maxC[0], maxC[1], maxC[2], maxC[3]];
        for (int c = 0; c < 4; c++)
        {
            if (c == domC) continue;
            long cov = 0;
            for (int i = 0; i < 16; i++)
            {
                int dDom = rgba64[i * 4 + domC] * 16 - sumC[domC];
                int dCur = rgba64[i * 4 + c] * 16 - sumC[c];
                cov += (long)dDom * dCur;
            }
            if (cov < 0) (startC[c], endC[c]) = (endC[c], startC[c]);
        }

        int bestErr = int.MaxValue;
        Span<int> bestQ0 = stackalloc int[4];
        Span<int> bestQ1 = stackalloc int[4];
        int bestP0 = 0, bestP1 = 0;
        Span<int> bestIdx = stackalloc int[16];

        Span<int> q0 = stackalloc int[4];
        Span<int> q1 = stackalloc int[4];
        Span<int> e0 = stackalloc int[4];
        Span<int> e1 = stackalloc int[4];
        Span<int> curIdx = stackalloc int[16];

        for (int p0 = 0; p0 <= 1; p0++)
        {
            for (int p1 = 0; p1 <= 1; p1++)
            {
                for (int c = 0; c < 4; c++)
                {
                    q0[c] = Math.Clamp((startC[c] - p0 + 1) >> 1, 0, 127);
                    q1[c] = Math.Clamp((endC[c] - p1 + 1) >> 1, 0, 127);
                    e0[c] = (q0[c] << 1) | p0;
                    e1[c] = (q1[c] << 1) | p1;
                }

                int totalErr = 0;
                for (int i = 0; i < 16; i++)
                {
                    int pr = rgba64[i * 4], pg = rgba64[i * 4 + 1], pb = rgba64[i * 4 + 2], pa = rgba64[i * 4 + 3];
                    int pixBestW = 0, pixBestErr = int.MaxValue;
                    for (int wIdx = 0; wIdx < 16; wIdx++)
                    {
                        int w = Bc7Weights4[wIdx];
                        int ir = ((64 - w) * e0[0] + w * e1[0] + 32) >> 6;
                        int ig = ((64 - w) * e0[1] + w * e1[1] + 32) >> 6;
                        int ib = ((64 - w) * e0[2] + w * e1[2] + 32) >> 6;
                        int ia = ((64 - w) * e0[3] + w * e1[3] + 32) >> 6;
                        int err = (pr - ir) * (pr - ir) + (pg - ig) * (pg - ig) + (pb - ib) * (pb - ib) + (pa - ia) * (pa - ia);
                        if (err < pixBestErr) { pixBestErr = err; pixBestW = wIdx; }
                    }
                    curIdx[i] = pixBestW;
                    totalErr += pixBestErr;
                }

                if (totalErr < bestErr)
                {
                    bestErr = totalErr;
                    q0.CopyTo(bestQ0);
                    q1.CopyTo(bestQ1);
                    bestP0 = p0;
                    bestP1 = p1;
                    curIdx.CopyTo(bestIdx);
                }
            }
        }

        // Fix anchor pixel 0 index MSB == 0 (index[0] <= 7) by swapping endpoints when index[0] >= 8
        if (bestIdx[0] >= 8)
        {
            for (int c = 0; c < 4; c++) (bestQ0[c], bestQ1[c]) = (bestQ1[c], bestQ0[c]);
            (bestP0, bestP1) = (bestP1, bestP0);
            for (int i = 0; i < 16; i++) bestIdx[i] = 15 - bestIdx[i];
        }

        out16.Clear();
        int bitPos = 0;
        void WriteBits(Span<byte> buf, int val, int count)
        {
            for (int b = 0; b < count; b++)
            {
                if (((val >> b) & 1) != 0)
                    buf[bitPos >> 3] |= (byte)(1 << (bitPos & 7));
                bitPos++;
            }
        }

        WriteBits(out16, 0b1000000, 7); // Mode 6
        for (int c = 0; c < 4; c++)
        {
            WriteBits(out16, bestQ0[c], 7);
            WriteBits(out16, bestQ1[c], 7);
        }
        WriteBits(out16, bestP0, 1);
        WriteBits(out16, bestP1, 1);
        WriteBits(out16, bestIdx[0], 3);
        for (int i = 1; i < 16; i++)
            WriteBits(out16, bestIdx[i], 4);
    }

    public static void DecodeBc7Mode6Block(ReadOnlySpan<byte> block16, Span<byte> outRgba64)
    {
        int bitPos = 0;
        int ReadBits(ReadOnlySpan<byte> buf, int count)
        {
            int val = 0;
            for (int b = 0; b < count; b++)
            {
                if (((buf[bitPos >> 3] >> (bitPos & 7)) & 1) != 0)
                    val |= 1 << b;
                bitPos++;
            }
            return val;
        }

        int modeMask = ReadBits(block16, 7);
        if (modeMask != 0b1000000)
            throw new InvalidDataException($"Expected BC7 Mode 6 prefix 0x40, got 0x{modeMask:X2}");

        Span<int> q0 = stackalloc int[4];
        Span<int> q1 = stackalloc int[4];
        for (int c = 0; c < 4; c++)
        {
            q0[c] = ReadBits(block16, 7);
            q1[c] = ReadBits(block16, 7);
        }
        int p0 = ReadBits(block16, 1);
        int p1 = ReadBits(block16, 1);

        Span<int> e0 = stackalloc int[4];
        Span<int> e1 = stackalloc int[4];
        for (int c = 0; c < 4; c++)
        {
            e0[c] = (q0[c] << 1) | p0;
            e1[c] = (q1[c] << 1) | p1;
        }

        for (int i = 0; i < 16; i++)
        {
            int idx = ReadBits(block16, i == 0 ? 3 : 4);
            int w = Bc7Weights4[idx];
            for (int c = 0; c < 4; c++)
                outRgba64[i * 4 + c] = (byte)(((64 - w) * e0[c] + w * e1[c] + 32) >> 6);
        }
    }

    /// Decode the top mipmap level of a BC1 / DXT1 DDS texture (128B legacy or 148B DX10 header)
    /// into tight `width * height * 4` RGBA8 bytes.
    public static (byte[] rgba, int width, int height) DecodeBc1Dxt1ToRgba8(
        ReadOnlySpan<byte> ddsBytes, bool preserveCutoutAlpha = false)
    {
        if (ddsBytes.Length < 128)
            throw new InvalidDataException($"DDS buffer too short ({ddsBytes.Length} B)");
        int height = BinaryPrimitives.ReadInt32LittleEndian(ddsBytes.Slice(12, 4));
        int width = BinaryPrimitives.ReadInt32LittleEndian(ddsBytes.Slice(16, 4));
        bool isDx10 = Encoding.ASCII.GetString(ddsBytes.Slice(84, 4)) == "DX10";
        int hdrSize = isDx10 ? 148 : 128;

        int bw = Math.Max(1, (width + 3) / 4);
        int bh = Math.Max(1, (height + 3) / 4);
        byte[] outRgba = new byte[width * height * 4];
        Span<(byte r, byte g, byte b, byte a)> pal = stackalloc (byte, byte, byte, byte)[4];

        static (byte r, byte g, byte b) Unpack565(ushort c)
        {
            int r5 = (c >> 11) & 31;
            int g6 = (c >> 5) & 63;
            int b5 = c & 31;
            return ((byte)((r5 * 255 + 15) / 31), (byte)((g6 * 255 + 31) / 63), (byte)((b5 * 255 + 15) / 31));
        }

        int pos = hdrSize;
        for (int by = 0; by < bh; by++)
        {
            for (int bx = 0; bx < bw; bx++)
            {
                if (pos + 8 > ddsBytes.Length) break;
                ushort c0 = BinaryPrimitives.ReadUInt16LittleEndian(ddsBytes.Slice(pos, 2));
                ushort c1 = BinaryPrimitives.ReadUInt16LittleEndian(ddsBytes.Slice(pos + 2, 2));
                uint bits = BinaryPrimitives.ReadUInt32LittleEndian(ddsBytes.Slice(pos + 4, 4));
                pos += 8;

                var (r0, g0, b0) = Unpack565(c0);
                var (r1, g1, b1) = Unpack565(c1);
                pal[0] = (r0, g0, b0, 255);
                pal[1] = (r1, g1, b1, 255);
                if (c0 > c1)
                {
                    pal[2] = ((byte)((2 * r0 + r1 + 1) / 3), (byte)((2 * g0 + g1 + 1) / 3), (byte)((2 * b0 + b1 + 1) / 3), 255);
                    pal[3] = ((byte)((r0 + 2 * r1 + 1) / 3), (byte)((g0 + 2 * g1 + 1) / 3), (byte)((b0 + 2 * b1 + 1) / 3), 255);
                }
                else
                {
                    pal[2] = ((byte)((r0 + r1) / 2), (byte)((g0 + g1) / 2), (byte)((b0 + b1) / 2), 255);
                    pal[3] = (0, 0, 0, 0);
                }

                for (int py = 0; py < 4; py++)
                {
                    int y = by * 4 + py;
                    if (y >= height) continue;
                    for (int px = 0; px < 4; px++)
                    {
                        int x = bx * 4 + px;
                        if (x >= width) continue;
                        int ci = (int)((bits >> ((py * 4 + px) * 2)) & 3u);
                        int di = (y * width + x) * 4;
                        outRgba[di] = pal[ci].r;
                        outRgba[di + 1] = pal[ci].g;
                        outRgba[di + 2] = pal[ci].b;
                        outRgba[di + 3] = preserveCutoutAlpha ? pal[ci].a : (byte)255;
                    }
                }
            }
        }
        return (outRgba, width, height);
    }

    /// Bake Elden Ring `FC_M_0000_a` / `FC_F_0000_a` BC1 base skin texture tinted by the player's
    /// `ChrCustomize` skin RGB (`FACE + 0xB3..0xB5`) into `C[AMSN]` `_a`, `_m`, `_n` DDS maps so
    /// stitched neck/head-back (`hd_`) and collar (`bd_`) submeshes NEVER use the unbound
    /// `P[ChrCustomize][Skin].spx` shader (which otherwise renders silver-white chrome on armor!).
    public static (
        (byte[] dds, byte mips, byte fmt) albedo,
        (byte[] dds, byte mips, byte fmt) metallic,
        (byte[] dds, byte mips, byte fmt) normal)
        BakeErFaceSkinPbrDds(
            ReadOnlySpan<byte> fcAlbedoDds,
            (byte R, byte G, byte B) customizeRgb,
            bool downsampleLod,
            ReadOnlySpan<byte> fcNormalBc7Dds = default)
    {
        var (srcRgba, w, h) = DecodeBc1Dxt1ToRgba8(fcAlbedoDds);
        byte[]? nrmDec = null;
        if (fcNormalBc7Dds.Length >= 148)
        {
            var (nr, nw, nh) = DecodeBc7DdsToRgba8(fcNormalBc7Dds);
            if (nw == w && nh == h) nrmDec = nr;
        }
        if (downsampleLod && w >= 128 && h >= 128)
        {
            if (nrmDec != null)
                (nrmDec, _, _) = DownsampleRgba2x(nrmDec, w, h, isNormal: true);
            (srcRgba, w, h) = DownsampleRgba2x(srcRgba, w, h, isNormal: false);
        }

        static float SrgbToLin(float s) => s <= 0.04045f ? s / 12.92f : MathF.Pow((s + 0.055f) / 1.055f, 2.4f);
        static byte LinToSrgb(float l)
        {
            l = Math.Clamp(l, 0f, 1f);
            float s = l <= 0.0031308f ? l * 12.92f : 1.055f * MathF.Pow(l, 1f / 2.4f) - 0.055f;
            return (byte)Math.Clamp((int)MathF.Round(s * 255f), 0, 255);
        }

        // Reverse-engineered FC_M_0000_a actual neutral skin at #04#/#05# is (131, 101, 82) sRGB;
        // scale in linear space so neutral skin lands on `customizeRgb * 0.78` (~(147, 115, 96) sRGB),
        // matching both native ER `P[ChrCustomize][Skin]` bare chest and FFXIV `c0101f0007` skin.shpk!
        float tgtR = SrgbToLin(Math.Clamp(customizeRgb.R * 0.78f / 255f, 0.08f, 0.90f));
        float tgtG = SrgbToLin(Math.Clamp(customizeRgb.G * 0.78f / 255f, 0.06f, 0.88f));
        float tgtB = SrgbToLin(Math.Clamp(customizeRgb.B * 0.78f / 255f, 0.05f, 0.86f));
        float gainR = tgtR / MathF.Max(SrgbToLin(131f / 255f), 1e-4f);
        float gainG = tgtG / MathF.Max(SrgbToLin(101f / 255f), 1e-4f);
        float gainB = tgtB / MathF.Max(SrgbToLin(82f / 255f), 1e-4f);

        int pxCnt = w * h;
        byte[] aRgba = new byte[pxCnt * 4];
        byte[] mR8 = new byte[pxCnt]; // all 0 = 100% dielectric skin
        byte[] nRgba = new byte[pxCnt * 4];
        for (int i = 0; i < pxCnt; i++)
        {
            float sr = srcRgba[i * 4] / 255f;
            float sg = srcRgba[i * 4 + 1] / 255f;
            float sb = srcRgba[i * 4 + 2] / 255f;
            aRgba[i * 4] = LinToSrgb(Math.Clamp(SrgbToLin(sr) * gainR, 0f, 0.85f));
            aRgba[i * 4 + 1] = LinToSrgb(Math.Clamp(SrgbToLin(sg) * gainG, 0f, 0.85f));
            aRgba[i * 4 + 2] = LinToSrgb(Math.Clamp(SrgbToLin(sb) * gainB, 0f, 0.85f));
            aRgba[i * 4 + 3] = 255;

            float lum = 0.299f * sr + 0.587f * sg + 0.114f * sb;
            byte ao = (byte)Math.Clamp((int)MathF.Round((0.55f + 0.45f * Math.Clamp(lum * 1.4f, 0f, 1f)) * 255f), 80, 255);
            nRgba[i * 4] = nrmDec != null ? nrmDec[i * 4] : (byte)128;
            nRgba[i * 4 + 1] = nrmDec != null ? nrmDec[i * 4 + 1] : (byte)128;
            nRgba[i * 4 + 2] = 46;   // Natural matte skin smoothness
            nRgba[i * 4 + 3] = ao;   // Cavity AO
        }

        return (
            EncodeAlbedoDds(aRgba, w, h, alphaCutout: false),
            EncodeMetallicBc4Dds(mR8, w, h),
            EncodeNormalBc7Dds(nRgba, w, h));
    }

    /// Decode any BC7 (`DXGI_FORMAT_BC7_UNORM` / `BC7_UNORM_SRGB`, Modes 0..=7) 16-byte block into 16 RGBA8 pixels.
    public static void DecodeBc7Block(ReadOnlySpan<byte> block16, Span<byte> outRgba64)
    {
        byte b0 = block16[0];
        if (b0 == 0)
        {
            outRgba64.Clear();
            return;
        }
        int mode = System.Numerics.BitOperations.TrailingZeroCount(b0);
        if (mode >= 8)
        {
            outRgba64.Clear();
            return;
        }

        var m = Bc7Modes[mode];
        int bitPos = mode + 1;
        int ReadBits(ReadOnlySpan<byte> buf, int cnt)
        {
            int val = 0;
            for (int b = 0; b < cnt; b++)
            {
                if (((buf[bitPos >> 3] >> (bitPos & 7)) & 1) != 0)
                    val |= 1 << b;
                bitPos++;
            }
            return val;
        }
        static byte ExpandToU8(int val, int totalBits)
        {
            if (totalBits >= 8) return (byte)val;
            int shifted = val << (8 - totalBits);
            return (byte)(shifted | (shifted >> totalBits));
        }
        int WeightFor(int bits, int idx) => bits switch
        {
            2 => Bc7Weights2[idx & 3],
            3 => Bc7Weights3[idx & 7],
            4 => Bc7Weights4[idx & 15],
            _ => 0,
        };
        static byte Interp(byte e0, byte e1, int w)
            => (byte)(((64 - w) * e0 + w * e1 + 32) >> 6);

        int part = ReadBits(block16, m.PartBits);
        int rot = ReadBits(block16, m.RotBits);
        int idxMode = ReadBits(block16, m.IdxModeBits);

        Span<int> ep = stackalloc int[3 * 2 * 4]; // [s * 8 + e * 4 + ch]
        for (int ch = 0; ch < 3; ch++)
        {
            for (int s = 0; s < m.Subsets; s++)
            {
                ep[s * 8 + 0 * 4 + ch] = ReadBits(block16, m.ColBits);
                ep[s * 8 + 1 * 4 + ch] = ReadBits(block16, m.ColBits);
            }
        }
        if (m.AlphaBits > 0)
        {
            for (int s = 0; s < m.Subsets; s++)
            {
                ep[s * 8 + 0 * 4 + 3] = ReadBits(block16, m.AlphaBits);
                ep[s * 8 + 1 * 4 + 3] = ReadBits(block16, m.AlphaBits);
            }
        }

        bool hasPbit = m.EpPBits > 0 || m.SharedPBits > 0;
        int colTotBits = m.ColBits + (hasPbit ? 1 : 0);
        int alphaTotBits = m.AlphaBits > 0 ? m.AlphaBits + (hasPbit ? 1 : 0) : 0;
        if (m.EpPBits > 0)
        {
            for (int s = 0; s < m.Subsets; s++)
            {
                for (int e = 0; e < 2; e++)
                {
                    int pb = ReadBits(block16, 1);
                    for (int ch = 0; ch < 3; ch++)
                        ep[s * 8 + e * 4 + ch] = (ep[s * 8 + e * 4 + ch] << 1) | pb;
                    if (m.AlphaBits > 0)
                        ep[s * 8 + e * 4 + 3] = (ep[s * 8 + e * 4 + 3] << 1) | pb;
                }
            }
        }
        else if (m.SharedPBits > 0)
        {
            for (int s = 0; s < m.Subsets; s++)
            {
                int pb = ReadBits(block16, 1);
                for (int e = 0; e < 2; e++)
                {
                    for (int ch = 0; ch < 3; ch++)
                        ep[s * 8 + e * 4 + ch] = (ep[s * 8 + e * 4 + ch] << 1) | pb;
                    if (m.AlphaBits > 0)
                        ep[s * 8 + e * 4 + 3] = (ep[s * 8 + e * 4 + 3] << 1) | pb;
                }
            }
        }

        Span<byte> ep8 = stackalloc byte[3 * 2 * 4];
        ep8.Fill(255);
        for (int s = 0; s < m.Subsets; s++)
        {
            for (int e = 0; e < 2; e++)
            {
                for (int ch = 0; ch < 3; ch++)
                    ep8[s * 8 + e * 4 + ch] = ExpandToU8(ep[s * 8 + e * 4 + ch], colTotBits);
                if (m.AlphaBits > 0)
                    ep8[s * 8 + e * 4 + 3] = ExpandToU8(ep[s * 8 + e * 4 + 3], alphaTotBits);
            }
        }

        uint partMask = m.Subsets switch
        {
            1 => 0u,
            2 => Bc7Part2[part],
            _ => Bc7Part3[part],
        };
        bool IsAnchor(int px) => px == 0 || m.Subsets switch
        {
            1 => false,
            2 => px == Bc7Anchor2[part],
            _ => px == Bc7Anchor3[part].A0 || px == Bc7Anchor3[part].A1,
        };

        Span<int> idx1 = stackalloc int[16];
        for (int px = 0; px < 16; px++)
            idx1[px] = ReadBits(block16, IsAnchor(px) ? m.IdxBits - 1 : m.IdxBits);

        Span<int> idx2 = stackalloc int[16];
        if (m.Idx2Bits > 0)
        {
            for (int px = 0; px < 16; px++)
                idx2[px] = ReadBits(block16, px == 0 ? m.Idx2Bits - 1 : m.Idx2Bits);
        }

        for (int px = 0; px < 16; px++)
        {
            int sub = (int)((partMask >> (px * 2)) & 3u);
            int wc, wa;
            if (m.Idx2Bits > 0)
            {
                if (idxMode == 0)
                {
                    wc = WeightFor(m.IdxBits, idx1[px]);
                    wa = WeightFor(m.Idx2Bits, idx2[px]);
                }
                else
                {
                    wc = WeightFor(m.Idx2Bits, idx2[px]);
                    wa = WeightFor(m.IdxBits, idx1[px]);
                }
            }
            else
            {
                wc = wa = WeightFor(m.IdxBits, idx1[px]);
            }

            byte r = Interp(ep8[sub * 8 + 0], ep8[sub * 8 + 4], wc);
            byte g = Interp(ep8[sub * 8 + 1], ep8[sub * 8 + 5], wc);
            byte b = Interp(ep8[sub * 8 + 2], ep8[sub * 8 + 6], wc);
            byte a = m.AlphaBits > 0 ? Interp(ep8[sub * 8 + 3], ep8[sub * 8 + 7], wa) : (byte)255;
            switch (rot)
            {
                case 1: (r, a) = (a, r); break;
                case 2: (g, a) = (a, g); break;
                case 3: (b, a) = (a, b); break;
            }
            outRgba64[px * 4 + 0] = r;
            outRgba64[px * 4 + 1] = g;
            outRgba64[px * 4 + 2] = b;
            outRgba64[px * 4 + 3] = a;
        }
    }

    /// Decode the top mipmap level of a DX10 BC7 DDS texture (`DXGI_FORMAT_BC7_UNORM` 98 / `BC7_UNORM_SRGB` 99)
    /// into tight `width * height * 4` RGBA8 bytes.
    public static (byte[] rgba, int width, int height) DecodeBc7DdsToRgba8(ReadOnlySpan<byte> ddsBytes)
    {
        if (ddsBytes.Length < 148)
            throw new InvalidDataException($"BC7 DDS buffer too short ({ddsBytes.Length} B)");
        int height = BinaryPrimitives.ReadInt32LittleEndian(ddsBytes.Slice(12, 4));
        int width = BinaryPrimitives.ReadInt32LittleEndian(ddsBytes.Slice(16, 4));
        bool isDx10 = Encoding.ASCII.GetString(ddsBytes.Slice(84, 4)) == "DX10";
        int hdrSize = isDx10 ? 148 : 128;

        int bw = Math.Max(1, (width + 3) / 4);
        int bh = Math.Max(1, (height + 3) / 4);
        byte[] outRgba = new byte[width * height * 4];
        Span<byte> tile = stackalloc byte[64];

        int pos = hdrSize;
        for (int by = 0; by < bh; by++)
        {
            for (int bx = 0; bx < bw; bx++)
            {
                if (pos + 16 > ddsBytes.Length) break;
                DecodeBc7Block(ddsBytes.Slice(pos, 16), tile);
                pos += 16;

                for (int py = 0; py < 4; py++)
                {
                    int y = by * 4 + py;
                    if (y >= height) continue;
                    for (int px = 0; px < 4; px++)
                    {
                        int x = bx * 4 + px;
                        if (x >= width) continue;
                        int si = (py * 4 + px) * 4;
                        int di = (y * width + x) * 4;
                        outRgba[di + 0] = tile[si + 0];
                        outRgba[di + 1] = tile[si + 1];
                        outRgba[di + 2] = tile[si + 2];
                        outRgba[di + 3] = tile[si + 3];
                    }
                }
            }
        }
        return (outRgba, width, height);
    }

    /// Bake Elden Ring `FG_A_XXXX_a` (`BC7_UNORM_SRGB`) & optional `FG_A_XXXX_n` (`BC7_UNORM`) into
    /// `C[AMSN]` `_a`, `_m`, `_n` DDS maps for the stitched `#01#` (`Skin_LowerJaw`) mesh under open-face
    /// helms like `hd_m_1360` (`明珍阵笠`), auto-calibrating linear RGB gain across the lower-jaw skin UV
    /// region so `Skin_LowerJaw` matches `Skin_Neck` (`FC_M_0000_a`) seamlessly without any color seam!
    public static (
        (byte[] dds, byte mips, byte fmt) albedo,
        (byte[] dds, byte mips, byte fmt) metallic,
        (byte[] dds, byte mips, byte fmt) normal)
        BakeErFgFaceSkinPbrDds(
            ReadOnlySpan<byte> fgAlbedoBc7Dds,
            ReadOnlySpan<byte> fgNormalBc7Dds,
            (byte R, byte G, byte B) customizeRgb,
            bool downsampleLod)
    {
        var (srcRgba, w, h) = DecodeBc7DdsToRgba8(fgAlbedoBc7Dds);
        byte[]? nrmDec = null;
        if (fgNormalBc7Dds.Length >= 148)
        {
            var (nr, nw, nh) = DecodeBc7DdsToRgba8(fgNormalBc7Dds);
            if (nw == w && nh == h) nrmDec = nr;
        }
        if (downsampleLod && w >= 128 && h >= 128)
        {
            if (nrmDec != null)
                (nrmDec, _, _) = DownsampleRgba2x(nrmDec, w, h, isNormal: true);
            (srcRgba, w, h) = DownsampleRgba2x(srcRgba, w, h, isNormal: false);
        }

        static float SrgbToLin(float s) => s <= 0.04045f ? s / 12.92f : MathF.Pow((s + 0.055f) / 1.055f, 2.4f);
        static byte LinToSrgb(float l)
        {
            l = Math.Clamp(l, 0f, 1f);
            float s = l <= 0.0031308f ? l * 12.92f : 1.055f * MathF.Pow(l, 1f / 2.4f) - 0.055f;
            return (byte)Math.Clamp((int)MathF.Round(s * 255f), 0, 255);
        }

        // Measure actual neutral skin linear RGB inside `#01#` jaw UV region (`u=0.25..0.75, v=0.72..0.96`)
        double sumR = 0, sumG = 0, sumB = 0;
        int validCnt = 0;
        int x0 = (int)(w * 0.25f), x1 = (int)(w * 0.75f);
        int y0 = (int)(h * 0.72f), y1 = (int)(h * 0.96f);
        for (int y = y0; y < y1; y++)
        {
            for (int x = x0; x < x1; x++)
            {
                int pi = (y * w + x) * 4;
                float r = srcRgba[pi] / 255f, g = srcRgba[pi + 1] / 255f, b = srcRgba[pi + 2] / 255f;
                float lum = 0.299f * r + 0.587f * g + 0.114f * b;
                if (lum > 0.08f && lum < 0.92f)
                {
                    sumR += SrgbToLin(r);
                    sumG += SrgbToLin(g);
                    sumB += SrgbToLin(b);
                    validCnt++;
                }
            }
        }
        float baseLinR = validCnt > 16 ? (float)(sumR / validCnt) : SrgbToLin(132f / 255f);
        float baseLinG = validCnt > 16 ? (float)(sumG / validCnt) : SrgbToLin(98f / 255f);
        float baseLinB = validCnt > 16 ? (float)(sumB / validCnt) : SrgbToLin(85f / 255f);

        float tgtR = SrgbToLin(Math.Clamp(customizeRgb.R * 0.82f / 255f, 0.08f, 0.92f));
        float tgtG = SrgbToLin(Math.Clamp(customizeRgb.G * 0.82f / 255f, 0.06f, 0.90f));
        float tgtB = SrgbToLin(Math.Clamp(customizeRgb.B * 0.82f / 255f, 0.05f, 0.88f));
        float gainR = tgtR / MathF.Max(baseLinR, 1e-4f);
        float gainG = tgtG / MathF.Max(baseLinG, 1e-4f);
        float gainB = tgtB / MathF.Max(baseLinB, 1e-4f);

        int pxCnt = w * h;
        byte[] aRgba = new byte[pxCnt * 4];
        byte[] mR8 = new byte[pxCnt];
        byte[] nRgba = new byte[pxCnt * 4];
        for (int i = 0; i < pxCnt; i++)
        {
            float sr = srcRgba[i * 4] / 255f;
            float sg = srcRgba[i * 4 + 1] / 255f;
            float sb = srcRgba[i * 4 + 2] / 255f;
            aRgba[i * 4] = LinToSrgb(Math.Clamp(SrgbToLin(sr) * gainR, 0f, 0.85f));
            aRgba[i * 4 + 1] = LinToSrgb(Math.Clamp(SrgbToLin(sg) * gainG, 0f, 0.85f));
            aRgba[i * 4 + 2] = LinToSrgb(Math.Clamp(SrgbToLin(sb) * gainB, 0f, 0.85f));
            aRgba[i * 4 + 3] = 255;

            float lum = 0.299f * sr + 0.587f * sg + 0.114f * sb;
            byte ao = (byte)Math.Clamp((int)MathF.Round((0.55f + 0.45f * Math.Clamp(lum * 1.4f, 0f, 1f)) * 255f), 80, 255);
            nRgba[i * 4] = nrmDec != null ? nrmDec[i * 4] : (byte)128;
            nRgba[i * 4 + 1] = nrmDec != null ? nrmDec[i * 4 + 1] : (byte)128;
            nRgba[i * 4 + 2] = 46; // Identical matte skin smoothness to Skin_Neck
            nRgba[i * 4 + 3] = ao;
        }

        return (
            EncodeAlbedoDds(aRgba, w, h, alphaCutout: false),
            EncodeMetallicBc4Dds(mR8, w, h),
            EncodeNormalBc7Dds(nRgba, w, h));
    }
}
