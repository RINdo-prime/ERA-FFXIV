using System.Numerics;
using SoulsFormats;

namespace PartsConverter;

internal static class SeraphismSkeleton
{
    internal static bool Active(FLVER.Node node) => !node.Flags.HasFlag(FLVER.Node.NodeFlags.Disabled);

    internal static bool Cloth(FLVER.Node node) => node.Name.StartsWith("[cloth]", StringComparison.OrdinalIgnoreCase);

    internal static void Compact(FLVER2 model)
    {
        var nodes = model.Nodes;
        foreach (var node in nodes)
            if (Cloth(node) || !node.Flags.HasFlag(FLVER.Node.NodeFlags.Bone))
                node.Flags = FLVER.Node.NodeFlags.Disabled;

        int[] order = Enumerable.Range(0, nodes.Count).OrderBy(i => !Active(nodes[i])).ToArray();
        int activeCount = nodes.Count(Active);
        var remap = new short[order.Length];
        for (int i = 0; i < order.Length; i++)
            remap[order[i]] = checked((short)i);
        short Map(int index) => index == -1 ? (short)-1 : remap[index];

        // Resolve links against the old tree before moving nodes or writing any link.
        short SkipInactive(short index, Func<FLVER.Node, short> next)
        {
            while (index >= 0 && !Active(nodes[index]))
                index = next(nodes[index]);
            return Map(index);
        }
        var links = nodes.Select(node => !Active(node) ? ((short)-1, (short)-1, (short)-1, (short)-1) :
            (Map(node.ParentIndex), SkipInactive(node.FirstChildIndex, child => child.NextSiblingIndex),
                SkipInactive(node.NextSiblingIndex, next => next.NextSiblingIndex),
                SkipInactive(node.PreviousSiblingIndex, previous => previous.PreviousSiblingIndex))).ToArray();
        for (int i = 0; i < nodes.Count; i++)
        {
            var node = nodes[i];
            (node.ParentIndex, node.FirstChildIndex, node.NextSiblingIndex, node.PreviousSiblingIndex) = links[i];
            if (Active(node) && node.ParentIndex >= activeCount)
                throw new InvalidDataException($"Active node {node.Name} has an inactive parent.");
        }
        model.Nodes = order.Select(i => nodes[i]).ToList();

        // ER's direct-index armor layout uses the node table for vertex indices.
        // The mesh palette, when present, also contains node-table references.
        foreach (var mesh in model.Meshes)
        {
            if (mesh.NodeIndex >= 0)
                mesh.NodeIndex = remap[mesh.NodeIndex];
            for (int i = 0; i < mesh.BoneIndices.Count; i++)
                mesh.BoneIndices[i] = remap[mesh.BoneIndices[i]];
            foreach (var vertex in mesh.Vertices)
            for (int lane = 0; lane < 4; lane++)
            {
                int index = vertex.BoneWeights[lane] == 0f ? 0 : remap[vertex.BoneIndices[lane]];
                if (index >= activeCount || index > byte.MaxValue)
                    throw new InvalidDataException($"Vertex references bone {index} outside the active palette.");
                vertex.BoneIndices[lane] = index;
            }
        }

        // Parent/child/sibling indices address their own skeleton list. Only
        // NodeIndex references FLVER.Nodes, confirmed on the nonidentity AllSkeletons order.
        foreach (var skeleton in new[] { model.Skeletons.BaseSkeleton, model.Skeletons.AllSkeletons })
        foreach (var bone in skeleton)
            bone.NodeIndex = Map(bone.NodeIndex);

        foreach (var dummy in model.Dummies)
        {
            dummy.AttachBoneIndex = Map(dummy.AttachBoneIndex);
            dummy.ParentBoneIndex = Map(dummy.ParentBoneIndex);
        }
        RebuildBounds(model, activeCount);
    }

    internal static int Verify(string name, FLVER2 model)
    {
        var nodes = model.Nodes;
        int count = nodes.Count(Active);
        int firstDisabled = nodes.FindIndex(node => !Active(node));
        if (firstDisabled < 0) firstDisabled = nodes.Count;
        int activeCloth = nodes.Count(node => Active(node) && Cloth(node));
        int maxWeighted = -1;
        int badBoxes = ValidBox(model.Header.BoundingBoxMin, model.Header.BoundingBoxMax) ? 0 : 1;
        badBoxes += nodes.Count(node => !ValidBox(node.BoundingBoxMin, node.BoundingBoxMax));
        foreach (var mesh in model.Meshes)
        {
            if (mesh.BoundingBox is not { } box || !ValidBox(box.Min, box.Max) || !ValidBox(box.Unk, box.Unk))
                badBoxes++;
            if (mesh.NodeIndex < -1 || mesh.NodeIndex >= nodes.Count || mesh.BoneIndices.Any(index => index < 0 || index >= count))
                throw new InvalidDataException($"{name}: invalid mesh node reference.");
            foreach (var vertex in mesh.Vertices)
            for (int lane = 0; lane < 4; lane++)
                if (vertex.BoneWeights[lane] > 0f)
                    maxWeighted = Math.Max(maxWeighted, vertex.BoneIndices[lane]);
        }
        if (firstDisabled != count || maxWeighted >= count || activeCloth != 0 || badBoxes != 0
            || nodes.Take(count).Any(node => !node.Flags.HasFlag(FLVER.Node.NodeFlags.Bone)))
            throw new InvalidDataException($"{name}: invalid active palette or bounding boxes.");

        VerifyLinks(name, nodes.Take(count).Select(n => (n.ParentIndex, n.FirstChildIndex, n.NextSiblingIndex, n.PreviousSiblingIndex)).ToArray());
        foreach (var skeleton in new[] { model.Skeletons.BaseSkeleton, model.Skeletons.AllSkeletons })
        {
            if (skeleton.Count != nodes.Count || skeleton.Select(bone => bone.NodeIndex).Distinct().Count() != nodes.Count
                || skeleton.Any(bone => bone.NodeIndex < 0 || bone.NodeIndex >= nodes.Count))
                throw new InvalidDataException($"{name}: invalid skeleton node reference.");
            VerifyLinks(name, skeleton.Select(bone =>
                (bone.ParentIndex, bone.FirstChildIndex, bone.NextSiblingIndex, bone.PreviousSiblingIndex)).ToArray());
        }

        Console.WriteLine($"{name} activeCount={count} firstDisabled={firstDisabled} maxWeightedIdx={maxWeighted} "
            + $"contiguousPrefix=true activeCloth={activeCloth} invalidBoxes={badBoxes} "
            + $"vertices={model.Meshes.Sum(mesh => mesh.Vertices.Count)} meshes={model.Meshes.Count}");
        return count;
    }

    private static void VerifyLinks(string name, (short Parent, short Child, short Next, short Previous)[] links)
    {
        bool Valid(int index) => index >= -1 && index < links.Length;
        for (int i = 0; i < links.Length; i++)
        {
            var (parent, child, next, previous) = links[i];
            if (!Valid(parent) || !Valid(child) || !Valid(next) || !Valid(previous)
                || (child >= 0 && links[child].Parent != i)
                || (next >= 0 && (links[next].Previous != i || links[next].Parent != parent))
                || (previous >= 0 && (links[previous].Next != i || links[previous].Parent != parent)))
                throw new InvalidDataException($"{name}: inconsistent tree link at {i}.");
        }
    }

    private static bool ValidBox(Vector3 min, Vector3 max)
    {
        static bool Valid(float low, float high) => float.IsFinite(low) && float.IsFinite(high)
            && MathF.Abs(low) != float.MaxValue && MathF.Abs(high) != float.MaxValue && low <= high;
        return Valid(min.X, max.X) && Valid(min.Y, max.Y) && Valid(min.Z, max.Z);
    }

    private static void RebuildBounds(FLVER2 model, int activeCount)
    {
        var bind = new Matrix4x4?[activeCount];
        Matrix4x4 Bind(int index)
        {
            if (bind[index] is Matrix4x4 cached) return cached;
            var node = model.Nodes[index];
            Matrix4x4 matrix = node.ComputeLocalTransform();
            if (node.ParentIndex >= 0) matrix *= Bind(node.ParentIndex);
            bind[index] = matrix;
            return matrix;
        }
        var inverse = new Matrix4x4[activeCount];
        for (int i = 0; i < activeCount; i++)
            if (!Matrix4x4.Invert(Bind(i), out inverse[i]))
                throw new InvalidDataException($"Singular bind matrix for {model.Nodes[i].Name}.");

        var meshBounds = new Bounds();
        var nodeBounds = new Bounds[model.Nodes.Count];
        foreach (var mesh in model.Meshes)
        {
            var bounds = new Bounds();
            foreach (var vertex in mesh.Vertices)
            {
                bounds.Add(vertex.Position);
                meshBounds.Add(vertex.Position);
                for (int lane = 0; lane < 4; lane++)
                {
                    if (vertex.BoneWeights[lane] == 0f) continue;
                    int index = vertex.BoneIndices[lane];
                    nodeBounds[index].Add(Vector3.Transform(vertex.Position, inverse[index]));
                }
            }
            mesh.BoundingBox = new FLVER2.Mesh.BoundingBoxes { Min = bounds.Min, Max = bounds.Max };
        }
        model.Header.BoundingBoxMin = meshBounds.Min;
        model.Header.BoundingBoxMax = meshBounds.Max;
        for (int i = 0; i < model.Nodes.Count; i++)
        {
            model.Nodes[i].BoundingBoxMin = nodeBounds[i].Min;
            model.Nodes[i].BoundingBoxMax = nodeBounds[i].Max;
        }
    }

    private struct Bounds
    {
        private bool set;
        public Vector3 Min { get; private set; }
        public Vector3 Max { get; private set; }

        public void Add(Vector3 point)
        {
            Min = set ? Vector3.Min(Min, point) : point;
            Max = set ? Vector3.Max(Max, point) : point;
            set = true;
        }
    }
}
