using System.Numerics;
using System.Security.Cryptography;
using SoulsFormats;

namespace PartsConverter;

internal static class W14aPartsReadback
{
    public static void Rename(string input, string output, string from, string to)
    {
        var binder = BND4.Read(input);
        foreach (var file in binder.Files)
        {
            if (!file.Name.Contains(from, StringComparison.OrdinalIgnoreCase))
                throw new InvalidDataException($"Unexpected binder member {file.Name} in {input}.");
            file.Name = file.Name.Replace(from, to, StringComparison.OrdinalIgnoreCase);
        }
        binder.Write(output, binder.Compression);
    }

    public static int Compare(string manifest, string reference, string generated)
    {
        var entries = File.ReadLines(manifest)
            .Select(line => line.Split((char[]?)null, 3, StringSplitOptions.RemoveEmptyEntries))
            .Where(fields => fields.Length == 3 && (fields[2].StartsWith("parts/") || fields[2].StartsWith("chr/c4351")))
            .Select(fields => (Hash: fields[0], Path: fields[2])).ToArray();
        if (entries.Length != 89 || entries.Select(e => e.Path).Distinct().Count() != entries.Length)
            throw new InvalidDataException("The release profile must identify 86 parts and three dummy packages.");

        int present = 0, passed = 0, identical = 0;
        foreach (var (expectedHash, path) in entries)
        {
            string expectedPath = Path.Combine(reference, path);
            string actualPath = Path.Combine(generated, path);
            if (!File.Exists(actualPath))
            {
                Console.WriteLine($"[FAIL] {path}: missing generated file.");
                continue;
            }
            present++;
            try
            {
                bool sameBytes = Check(expectedPath, actualPath, expectedHash, path);
                if (sameBytes)
                    identical++;
                Console.WriteLine($"[PASS] {path}: package and model checks; identical bytes={sameBytes}.");
                passed++;
            }
            catch (Exception ex)
            {
                Console.WriteLine($"[FAIL] {path}: {ex.Message}");
            }
        }
        Console.WriteLine($"Parts/dummy readback: present={present}/{entries.Length} passed={passed}/{entries.Length} identical={identical}.");
        return passed == entries.Length ? 0 : 1;
    }

    private static bool Check(string expectedPath, string actualPath, string expectedHash, string path)
    {
        using var before = File.OpenRead(expectedPath);
        if (!string.Equals(Convert.ToHexString(SHA256.HashData(before)), expectedHash, StringComparison.OrdinalIgnoreCase))
            throw new InvalidDataException("Reference file does not match the release profile SHA-256.");

        var expected = BND4.Read(expectedPath);
        var actual = BND4.Read(actualPath);
        if (!expected.Files.Select(f => (f.ID, f.Name)).Order().SequenceEqual(
            actual.Files.Select(f => (f.ID, f.Name)).Order()))
            throw new InvalidDataException($"BND4 member IDs or names differ from reference. "
                + $"Expected [{string.Join(", ", expected.Files.Select(f => $"{f.ID}:{f.Name}"))}]. "
                + $"Generated [{string.Join(", ", actual.Files.Select(f => $"{f.ID}:{f.Name}"))}].");

        foreach (var file in actual.Files.Where(f => f.Name.EndsWith(".flver", StringComparison.OrdinalIgnoreCase)))
        {
            var model = FLVER2.Read(file.Bytes);
            var baseline = FLVER2.Read(expected.Files.Single(f => f.ID == file.ID).Bytes);
            int firstDisabled = model.Nodes.FindIndex(n => !SeraphismSkeleton.Active(n));
            if (firstDisabled < 0)
                firstDisabled = model.Nodes.Count;
            int active = model.Nodes.Count(SeraphismSkeleton.Active);
            int vertices = model.Meshes.Sum(m => m.Vertices.Count);
            int baselineVertices = baseline.Meshes.Sum(m => m.Vertices.Count);
            bool sameVertexCounts = model.Meshes.Select(m => m.Vertices.Count)
                .SequenceEqual(baseline.Meshes.Select(m => m.Vertices.Count));
            float? maxDisplacement = sameVertexCounts ? model.Meshes.Zip(baseline.Meshes)
                .SelectMany(pair => pair.First.Vertices.Zip(pair.Second.Vertices))
                .Select(pair => Vector3.Distance(pair.First.Position, pair.Second.Position)).DefaultIfEmpty().Max() : null;
            Console.WriteLine(FormattableString.Invariant(
                $"{path}/{file.ID}: active={active} firstDisabled={firstDisabled} meshes={model.Meshes.Count}/{baseline.Meshes.Count} vertices={vertices}/{baselineVertices} maxMatchedVertexDelta={maxDisplacement * 1000:F4} mm"));
            if (maxDisplacement > 0)
            {
                foreach (var pair in model.Meshes.Zip(baseline.Meshes))
                {
                    float max = pair.First.Vertices.Zip(pair.Second.Vertices)
                        .Select(v => Vector3.Distance(v.First.Position, v.Second.Position)).DefaultIfEmpty().Max();
                    if (max > 0)
                        Console.WriteLine(FormattableString.Invariant(
                            $"  {model.Materials[pair.First.MaterialIndex].Name}: {max * 1000:F4} mm"));
                }
            }
            if (firstDisabled != active)
                throw new InvalidDataException("FLVER2 active node prefix is discontinuous.");
            if (!Finite(model.Header.BoundingBoxMin) || !Finite(model.Header.BoundingBoxMax)
                || model.Nodes.Any(n => !Finite(n.BoundingBoxMin) || !Finite(n.BoundingBoxMax))
                || model.Meshes.Any(m => m.BoundingBox is { } box && (!Finite(box.Min) || !Finite(box.Max))))
                throw new InvalidDataException("FLVER2 contains a nonfinite bounding box.");
            if (!sameVertexCounts)
                throw new InvalidDataException("FLVER2 mesh vertex counts differ from reference.");
            if (!model.Meshes.SelectMany(m => m.FaceSets.Select(f => f.Indices.Count)).SequenceEqual(
                baseline.Meshes.SelectMany(m => m.FaceSets.Select(f => f.Indices.Count))))
                throw new InvalidDataException("FLVER2 face-set index counts differ from reference.");
            if (!float.IsFinite(maxDisplacement!.Value) || maxDisplacement.Value > 0.000001f
                || model.Meshes.Any(m => m.Vertices.Any(v => !Finite(v.Position))))
                throw new InvalidDataException("FLVER2 contains a nonfinite vertex or displacement over 0.001 mm.");
        }

        foreach (var file in actual.Files.Where(f => f.Name.EndsWith(".tpf", StringComparison.OrdinalIgnoreCase)))
        {
            var expectedTpf = TPF.Read(expected.Files.Single(f => f.ID == file.ID).Bytes);
            var actualTpf = TPF.Read(file.Bytes);
            if (!expectedTpf.Textures.Select(t => (t.Name, t.Format, t.Mipmaps)).Order().SequenceEqual(
                actualTpf.Textures.Select(t => (t.Name, t.Format, t.Mipmaps)).Order()))
                throw new InvalidDataException("TPF texture names, formats or mip counts differ from reference.");
        }

        using var after = File.OpenRead(actualPath);
        return string.Equals(Convert.ToHexString(SHA256.HashData(after)), expectedHash, StringComparison.OrdinalIgnoreCase);
    }

    private static bool Finite(Vector3 v) => float.IsFinite(v.X) && float.IsFinite(v.Y) && float.IsFinite(v.Z);
}
