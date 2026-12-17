using System.Numerics;
using SoulsFormats;

namespace PartsConverter;

internal static class ScholarEducationFit
{
    private const float HairClearance = 0.001f;

    internal static void FitHair(FLVER2 model)
    {
        var hat = ScholarEducationReadback.Mesh(model, ScholarEducationBuilder.HatStem);
        var hair = ScholarEducationReadback.Mesh(model, ScholarEducationBuilder.HairStem);
        var inner = InnerCrown(hat);
        var before = HairOutside(hair, inner);
        int head = BoneMapper.FindActiveErNodeIndex(model.Nodes, "Head");
        ScholarEducationReadback.Require(model.Nodes[head].Name == "Head", "No active Head node for the crown fit");
        foreach (var vertex in hair.Vertices)
        {
            Vector3 position = vertex.Position;
            position.Y = MathF.Min(position.Y, Ceiling(inner, position) - HairClearance);
            vertex.Position = position;
            // The rigid hat and clipped hair need the same moving reference.
            for (int lane = 0; lane < 4; lane++)
            {
                vertex.BoneIndices[lane] = lane == 0 ? head : 0;
                vertex.BoneWeights[lane] = lane == 0 ? 1f : 0f;
            }
        }
        var tangents = FlverBuilder.ComputeErAnalyticalTangents(
            hair.Vertices.Select(v => v.Position).ToArray(), hair.Vertices.Select(v => v.Normal).ToArray(),
            hair.Vertices.Select(v => new Vector2(v.UVs[0].X, v.UVs[0].Y)).ToArray(),
            ScholarEducationReadback.Indices(hair));
        for (int i = 0; i < hair.Vertices.Count; i++)
            hair.Vertices[i].Tangents[0] = tangents[i];
        var after = HairOutside(hair, inner);
        Console.WriteLine(FormattableString.Invariant($"h0149 inner-crown fit: {before.Count}v/{before.Max * 1000:F3} mm -> {after.Count}v/{after.Max * 1000:F3} mm"));
    }

    internal static (int Count, float Max) HairOutside(FLVER2.Mesh hair, Plane[] inner)
    {
        float[] excess = hair.Vertices.Select(v => v.Position.Y - Ceiling(inner, v.Position)).ToArray();
        return (excess.Count(p => p > 0), MathF.Max(0f, excess.Max()));
    }

    internal static void CompactTrimmedSkin(FLVER2.Mesh skin)
    {
        int[] active = ScholarEducationReadback.Indices(skin).Distinct().Order().ToArray();
        var mapping = new int[skin.Vertices.Count];
        for (int i = 0; i < active.Length; i++)
            mapping[active[i]] = i;
        skin.Vertices = active.Select(i => skin.Vertices[i]).ToList();
        foreach (var faces in skin.FaceSets)
            for (int i = 0; i < faces.Indices.Count; i++)
                faces.Indices[i] = mapping[faces.Indices[i]];
    }

    internal static Plane[] InnerCrown(FLVER2.Mesh hat)
    {
        // The broad underside of the tilted e0780 crown is the low fan of rim triangles.
        // Use its lower envelope across the hair footprint, including outside the rim.
        var faces = ScholarEducationReadback.Triangles(hat).Where(tri =>
        {
            var cross = Vector3.Cross(tri.B - tri.A, tri.C - tri.A);
            float area2 = cross.Length();
            return MathF.Min(tri.A.Y, MathF.Min(tri.B.Y, tri.C.Y)) > 1.68f
                && area2 is > 0.0014f and < 0.0020f && MathF.Abs(cross.Y) / area2 > 0.8f;
        }).Select(tri => Plane.CreateFromVertices(tri.A, tri.B, tri.C)).ToArray();
        ScholarEducationReadback.Require(faces.Length == 14, $"Expected 14 e0780 underside fan planes, found {faces.Length}");
        return faces;
    }

    private static float Ceiling(Plane[] planes, Vector3 p) =>
        planes.Min(plane => -(plane.D + plane.Normal.X * p.X + plane.Normal.Z * p.Z) / plane.Normal.Y);
}
