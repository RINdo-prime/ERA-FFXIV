using System.Numerics;
using SoulsFormats;

namespace PartsConverter;

internal static class ScholarEducationLegSeams
{
    internal static void Verify(string name, FLVER2.Mesh shorts, FLVER2.Mesh shins, FLVER2.Mesh boots)
    {
        var bootTriangles = ScholarEducationReadback.Triangles(boots).ToArray();
        var shortsTriangles = ScholarEducationReadback.Triangles(shorts).ToArray();
        var skinTriangles = ScholarEducationReadback.Triangles(shins).ToArray();
        int tested = 0, outside = 0;
        float maxOutside = 0f, cuffOverlap = float.PositiveInfinity, shortsOverlap = float.PositiveInfinity;
        foreach (int side in new[] { -1, 1 })
        {
            var center = new Vector2(side * 0.09f, -0.012f);
            var boot = OnSide(bootTriangles, side);
            var pant = OnSide(shortsTriangles, side);
            var skin = OnSide(skinTriangles, side);
            foreach (var vertex in ScholarEducationReadback.VisibleVertices(shins).Where(v => Math.Sign(v.Position.X) == side))
            {
                Vector3 p = vertex.Position;
                Vector2 radial = new Vector2(p.X, p.Z) - center;
                var section = Section(boot, center, Vector2.Normalize(radial)).ToArray();
                float lip = section.Max(point => point.Y);
                if (p.Y >= lip) continue;
                tested++;
                float outer = section.Zip(section.Skip(1), (_, _) => 0f).DefaultIfEmpty().Max();
                outer = HorizontalRadius(boot, center, Vector2.Normalize(radial), p.Y);
                float excess = radial.Length() - outer;
                if (excess <= 0f) continue;
                outside++;
                maxOutside = MathF.Max(maxOutside, excess);
            }
            for (int i = 0; i < 32; i++)
            {
                float angle = MathF.Tau * i / 32;
                Vector2 direction = new(MathF.Cos(angle), MathF.Sin(angle));
                var rawSkin = Section(skin, center, direction).ToArray();
                float mouth = Section(boot, center, direction).Max(p => p.Y);
                float hem = Section(pant, center, direction).Min(p => p.Y);
                cuffOverlap = MathF.Min(cuffOverlap, mouth - rawSkin.Min(p => p.Y));
                shortsOverlap = MathF.Min(shortsOverlap, rawSkin.Max(p => p.Y) - hem);
            }
        }
        Console.WriteLine(FormattableString.Invariant($"{name} bare leg 312 -> 32 triangles; boot exterior {outside}v/{maxOutside * 1000:F3} mm ({tested} cuff-overlap vertices); minimum 32-angle overlaps boot={cuffOverlap * 1000:F3} mm, hem={shortsOverlap * 1000:F3} mm"));
        ScholarEducationReadback.Require(tested > 0 && outside == 0 && cuffOverlap >= 0f && shortsOverlap >= 0f,
            $"{name} boot/skin/shorts continuity gate failed");
    }

    private static (Vector3 A, Vector3 B, Vector3 C)[] OnSide(
        (Vector3 A, Vector3 B, Vector3 C)[] triangles, int side) =>
        triangles.Where(triangle => side * (triangle.A.X + triangle.B.X + triangle.C.X) > 0).ToArray();

    private static IEnumerable<(float Radius, float Y)> Section((Vector3 A, Vector3 B, Vector3 C)[] triangles,
        Vector2 center, Vector2 direction)
    {
        var axis = new Vector2(-direction.Y, direction.X);
        foreach (var (a, b, c) in triangles)
        {
            foreach (var (first, second) in new[] { (a, b), (b, c), (c, a) })
            {
                float da = Vector2.Dot(new Vector2(first.X, first.Z) - center, axis);
                float db = Vector2.Dot(new Vector2(second.X, second.Z) - center, axis);
                if (da * db > 0f || MathF.Abs(da - db) < 1e-7f) continue;
                Vector3 hit = Vector3.Lerp(first, second, da / (da - db));
                float radius = Vector2.Dot(new Vector2(hit.X, hit.Z) - center, direction);
                if (radius > 0f) yield return (radius, hit.Y);
            }
        }
    }

    private static float HorizontalRadius((Vector3 A, Vector3 B, Vector3 C)[] triangles,
        Vector2 center, Vector2 direction, float y)
    {
        float max = 0f;
        var origin = new Vector3(center.X, y, center.Y);
        var ray = new Vector3(direction.X, 0f, direction.Y);
        foreach (var (a, b, c) in triangles)
        {
            Vector3 ab = b - a, ac = c - a;
            Vector3 cross = Vector3.Cross(ray, ac);
            float det = Vector3.Dot(ab, cross);
            if (MathF.Abs(det) < 1e-9f) continue;
            Vector3 delta = origin - a;
            float u = Vector3.Dot(delta, cross) / det;
            if (u < -1e-5f || u > 1.00001f) continue;
            Vector3 q = Vector3.Cross(delta, ab);
            float v = Vector3.Dot(ray, q) / det;
            if (v < -1e-5f || u + v > 1.00001f) continue;
            max = MathF.Max(max, Vector3.Dot(ac, q) / det);
        }
        return max;
    }
}
