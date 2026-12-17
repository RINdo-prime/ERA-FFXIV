using System.Buffers.Binary;
using System.Text.Json;

namespace PartsConverter;

internal static class SeraphismSkin
{
    private const int VertexStride = 120; // ffxiv-mdl-reader intermediate vertex, including all skin channels
    private const int HeaderSize = 8;

    internal static void Split(string stage, IntermediateBundle source, IntermediateMesh skin)
    {
        var bytes = File.ReadAllBytes(Path.Combine(stage, skin.GeomFile));
        int vertices = BinaryPrimitives.ReadInt32LittleEndian(bytes);
        int indices = BinaryPrimitives.ReadInt32LittleEndian(bytes.AsSpan(4));
        int indexStart = HeaderSize + vertices * VertexStride;
        if ((vertices, indices) != (765, 2940) || bytes.Length != indexStart + indices * sizeof(ushort))
            throw new InvalidDataException("Unexpected b0001 geometry stream.");

        var torso = new bool[vertices];
        int front = 0, back = 0;
        for (int i = 0; i < vertices; i++)
        {
            var position = bytes.AsSpan(HeaderSize + i * VertexStride);
            float x = BinaryPrimitives.ReadSingleLittleEndian(position);
            float z = BinaryPrimitives.ReadSingleLittleEndian(position[8..]);
            if (MathF.Abs(x) == 0.25f)
                throw new InvalidDataException("b0001 vertex on the torso/hand partition.");
            torso[i] = MathF.Abs(x) < 0.25f;
            if (!torso[i]) continue;
            if (z > 0f) front++;
            if (z < 0f) back++;
        }
        if ((front, back) != (68, 63) || torso.Count(value => value) != 131)
            throw new InvalidDataException("Unexpected b0001 chest/back partition.");

        WriteSlice("torso", true, 132);
        WriteSlice("hands", false, 848);

        void WriteSlice(string name, bool isTorso, int triangles)
        {
            int[] selected = Enumerable.Range(0, vertices).Where(i => torso[i] == isTorso).ToArray();
            var map = new ushort[vertices];
            for (int i = 0; i < selected.Length; i++)
                map[selected[i]] = checked((ushort)i);

            var remapped = new List<ushort>();
            var referenced = new HashSet<int>();
            int IndexAt(int i) => BinaryPrimitives.ReadUInt16LittleEndian(bytes.AsSpan(indexStart + i * sizeof(ushort)));
            for (int i = 0; i < indices; i += 3)
            {
                (int a, int b, int c) = (IndexAt(i), IndexAt(i + 1), IndexAt(i + 2));
                if (torso[a] != torso[b] || torso[a] != torso[c])
                    throw new InvalidDataException("A b0001 triangle crosses the torso/hand partition.");
                if (torso[a] != isTorso) continue;
                remapped.Add(map[a]);
                remapped.Add(map[b]);
                remapped.Add(map[c]);
                referenced.Add(a);
                referenced.Add(b);
                referenced.Add(c);
            }
            if (remapped.Count != triangles * 3 || referenced.Count != selected.Length)
                throw new InvalidDataException($"Unexpected b0001 {name} triangle coverage.");

            string geom = $"b0001_{name}_geom.bin";
            using (var writer = new BinaryWriter(File.Create(Path.Combine(stage, geom))))
            {
                writer.Write(selected.Length);
                writer.Write(remapped.Count);
                foreach (int original in selected)
                    writer.Write(bytes, HeaderSize + VertexStride * original, VertexStride);
                foreach (ushort index in remapped)
                    writer.Write(index);
            }
            var slice = skin with { GeomFile = geom, VertexCount = selected.Length, IndexCount = remapped.Count, DoubleSided = true };
            File.WriteAllText(Path.Combine(stage, $"b0001_{name}_manifest.json"),
                JsonSerializer.Serialize(source with { Meshes = [slice] }));
        }
    }
}
