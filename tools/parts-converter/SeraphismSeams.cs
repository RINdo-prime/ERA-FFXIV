using System.Numerics;
using SoulsFormats;

namespace PartsConverter;

internal static class SeraphismSeams
{
    // These meshes share the c0101 fit. The lower face opening ends below
    // 1.620 m and remains open wherever the covering geometry has no ray hit.
    private static readonly Vector3 HeadInterior = new(0f, 1.625f, -0.016f);
    private const float OpeningTop = 1.620f;

    internal static void Verify(string name, FLVER2 head, FLVER2 body)
    {
        var crown = head.Meshes[0];
        var face = head.Meshes.Skip(1).ToArray();
        VerifyCrown(name, crown, face);
        VerifyNeck(name, head, body);
    }

    private static void VerifyCrown(string name, FLVER2.Mesh crown, FLVER2.Mesh[] face)
    {
        var outer = VisibleIndices(crown).Chunk(3).Select(tri => new Triangle(
            crown.Vertices[tri[0]].Position, crown.Vertices[tri[1]].Position, crown.Vertices[tri[2]].Position)).ToArray();
        int tested = 0, opening = 0, covered = 0, outside = 0;
        float maxOutside = 0f;
        foreach (var mesh in face)
        foreach (int index in VisibleIndices(mesh).Distinct())
        {
            tested++;
            Vector3 point = mesh.Vertices[index].Position;
            Vector3 ray = point - HeadInterior;
            float outermost = 0f;
            foreach (var triangle in outer)
                outermost = MathF.Max(outermost, triangle.DistanceAlong(ray));
            if (outermost == 0f && point.Y < OpeningTop)
            {
                opening++;
                continue;
            }
            if (outermost > 0f) covered++;
            float excess = (1f - outermost) * ray.Length();
            if (excess > 0f)
            {
                outside++;
                maxOutside = MathF.Max(maxOutside, excess);
            }
        }
        Console.WriteLine(FormattableString.Invariant($"{name} crown ray test: {tested} rendered face vertices, {covered} covered, {opening} below opening, outside={outside}v/{maxOutside * 1000f:F3} mm"));
        if (covered == 0 || outside != 0)
            throw new InvalidDataException($"{name}: visible face vertices project outside the crown.");
    }

    private static void VerifyNeck(string name, FLVER2 head, FLVER2 body)
    {
        var face = head.Meshes[1];
        var torso = body.Meshes[2];
        var faceVertices = VisibleIndices(face).Distinct().Select(i => face.Vertices[i]).ToArray();
        static IEnumerable<(string Bone, float Weight)> Weights(FLVER.Vertex v, FLVER2 model) =>
            Enumerable.Range(0, 4).Where(i => v.BoneWeights[i] > 0f)
                .Select(i => (model.Nodes[v.BoneIndices[i]].Name, v.BoneWeights[i])).OrderBy(entry => entry.Name);
        // Coincident c0101 neck vertices survive the split into head and body slots.
        var join = torso.Vertices.Where(v => faceVertices.Any(f =>
            Vector3.DistanceSquared(v.Position, f.Position) <= 1e-10f
            && Weights(v, body).SequenceEqual(Weights(f, head)))).Select(v => v.Position).ToArray();
        if (join.Length != 12)
            throw new InvalidDataException($"{name}: expected 12 face/torso neck vertices matching in position and weights, found {join.Length}.");

        float neckHalfWidth = join.Max(p => MathF.Abs(p.X));
        float upper = join.Max(p => p.Y);
        // The two hanging edges beside the neck are the connected covering
        // geometry here. Ignore the outboard veil flaps and the open face center.
        float near = join.Min(n => n.Z) - 0.04f;
        float far = join.Max(n => n.Z) + 0.04f;
        float EdgeY(int side) => head.Meshes[0].Vertices.Select(v => v.Position)
            .Where(p => side * p.X >= neckHalfWidth - 0.005f && side * p.X <= neckHalfWidth + 0.005f)
            .Where(p => p.Z >= near && p.Z <= far)
            .Min(p => p.Y);
        float edge = MathF.Max(EdgeY(-1), EdgeY(1));
        float overlap = upper - edge;
        Console.WriteLine(FormattableString.Invariant($"{name} neck: {join.Length} coincident skin vertices, upper={upper:F6} m, side veil edge={edge:F6} m, vertical overlap={overlap * 1000f:F3} mm"));
        if (overlap < 0.021f)
            throw new InvalidDataException($"{name}: crown/torso neck overlap is below 21 mm.");
    }

    private static List<int> VisibleIndices(FLVER2.Mesh mesh) =>
        mesh.FaceSets.Single(face => face.Flags == FLVER2.FaceSet.FSFlags.None).Indices;

    private readonly record struct Triangle(Vector3 A, Vector3 B, Vector3 C)
    {
        internal float DistanceAlong(Vector3 ray)
        {
            Vector3 ab = B - A, ac = C - A;
            Vector3 cross = Vector3.Cross(ray, ac);
            float det = Vector3.Dot(ab, cross);
            if (MathF.Abs(det) < 1e-12f) return 0f;
            Vector3 origin = HeadInterior - A;
            float u = Vector3.Dot(origin, cross) / det;
            Vector3 q = Vector3.Cross(origin, ab);
            float v = Vector3.Dot(ray, q) / det;
            const float edgeEpsilon = 1e-6f;
            if (u < -edgeEpsilon || v < -edgeEpsilon || u + v > 1f + edgeEpsilon) return 0f;
            return MathF.Max(0f, Vector3.Dot(ac, q) / det);
        }
    }
}
