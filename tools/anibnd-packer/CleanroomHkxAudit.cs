using System.Numerics;
using HKLib.hk2018;
using HKLib.Serialization.hk2018.Binary;
using SoulsFormats;

internal static class CleanroomHkxAudit
{
    public static void AuditDirectory(string gameDir, string path, string? referencePath)
    {
        var actual = ReadDirectory(path);
        var expected = referencePath is null ? null : ReadDirectory(referencePath);
        Audit(gameDir, actual, expected);
    }

    private static Dictionary<int, ReadOnlyMemory<byte>> ReadDirectory(string path) =>
        Directory.EnumerateFiles(path, "a000_*.hkx").ToDictionary(
            path => int.Parse(Path.GetFileNameWithoutExtension(path).AsSpan(5)),
            path => (ReadOnlyMemory<byte>)File.ReadAllBytes(path));

    internal static void Audit(string gameDir, Dictionary<int, ReadOnlyMemory<byte>> actual,
        Dictionary<int, ReadOnlyMemory<byte>>? expected)
    {
        if (actual.Count != 236 || (expected != null && !actual.Keys.Order().SequenceEqual(expected.Keys.Order())))
            throw new InvalidDataException("Expected the complete 236-slot HKX set");
        using var archives = new ErGameArchiveSource(gameDir);
        var serializer = new HavokBinarySerializer();
        var binder = BND4.Read(archives.ReadRequiredFile("/chr/c0000_a00_hi.anibnd.dcx"));
        var compendium = binder.Files.Single(f => f.Name.EndsWith(".compendium", StringComparison.OrdinalIgnoreCase));
        using (var stream = new MemoryStream(compendium.Bytes.ToArray()))
            serializer.LoadCompendium(stream);
        int totalFrames = 0, totalBlocks = 0, motionClips = 0, totalMotionSamples = 0;
        float maxDurationError = 0, maxMotionTranslation = 0, maxMotionYaw = 0;
        int failures = 0;
        foreach (var (id, payload) in actual.OrderBy(pair => pair.Key))
        {
            try
            {
                var (clip, binding, motion) = Read(serializer, payload);
                totalFrames += clip.m_numFrames;
                totalBlocks += clip.m_numBlocks;
                if (motion != null)
                {
                    motionClips++;
                    totalMotionSamples += motion.m_referenceFrameSamples.Count;
                }
                if (expected is null)
                    continue;

                var (reference, referenceBinding, referenceMotion) = Read(serializer, expected[id]);
                float durationError = MathF.Abs(clip.m_duration - reference.m_duration);
                if (clip.m_numFrames != reference.m_numFrames || durationError > 0.000001f)
                    throw new InvalidDataException($"frame count {clip.m_numFrames}/{reference.m_numFrames}, duration delta {durationError:R} s");
                maxDurationError = MathF.Max(maxDurationError, durationError);
                if ((motion is null) != (referenceMotion is null))
                    throw new InvalidDataException("reference motion presence differs");
                if (motion != null && referenceMotion != null)
                {
                    if (motion.m_referenceFrameSamples.Count != referenceMotion.m_referenceFrameSamples.Count
                        || MathF.Abs(motion.m_duration - referenceMotion.m_duration) > 0.000001f)
                        throw new InvalidDataException("reference motion sample count or duration differs");
                    if (Vector4.Distance(motion.m_up, referenceMotion.m_up) > 0.000001f
                        || Vector4.Distance(motion.m_forward, referenceMotion.m_forward) > 0.000001f)
                        throw new InvalidDataException("reference motion axes differ");
                    foreach (var (sample, refSample) in motion.m_referenceFrameSamples.Zip(referenceMotion.m_referenceFrameSamples))
                    {
                        var delta = sample - refSample;
                        maxMotionTranslation = MathF.Max(maxMotionTranslation, new Vector3(delta.X, delta.Y, delta.Z).Length());
                        maxMotionYaw = MathF.Max(maxMotionYaw, MathF.Abs(delta.W));
                    }
                }
                if (binding.m_originalSkeletonName != referenceBinding.m_originalSkeletonName
                    || binding.m_blendHint != referenceBinding.m_blendHint
                    || !BoneIndices(clip, binding).SequenceEqual(BoneIndices(reference, referenceBinding)))
                    throw new InvalidDataException($"binding differs from reference: skeleton {binding.m_originalSkeletonName}/{referenceBinding.m_originalSkeletonName}, blend {binding.m_blendHint}/{referenceBinding.m_blendHint}, mapped bones {binding.m_transformTrackToBoneIndices.Count}/{referenceBinding.m_transformTrackToBoneIndices.Count}, tracks {clip.m_numberOfTransformTracks}/{reference.m_numberOfTransformTracks}, mismatched map positions {BoneIndices(clip, binding).Zip(BoneIndices(reference, referenceBinding)).Count(pair => pair.First != pair.Second)}");
            }
            catch (Exception error)
            {
                failures++;
                Console.Error.WriteLine($"  [FAIL] HKLib a000_{id:D6}: {error.Message}");
            }
        }
        Console.WriteLine($"  HKLib / {Path.GetFileName(compendium.Name)}: {actual.Count} HKXs, {totalFrames} frames, {totalBlocks} spline blocks, {motionClips} motion clips, {totalMotionSamples} motion samples.");
        if (expected != null)
            Console.WriteLine($"  Reference comparison: max duration delta {maxDurationError:R} s; max extracted motion translation delta {maxMotionTranslation:R} m, yaw delta {maxMotionYaw:R} rad.");
        if (maxMotionTranslation > 0.000001f || maxMotionYaw > 0.000001f)
            throw new InvalidDataException("Extracted motion exceeds 1e-6 m / rad reference tolerance");
        if (failures != 0)
            throw new InvalidDataException($"{failures}/{actual.Count} HKLib clip audits failed");
    }

    private static (hkaSplineCompressedAnimation Clip, hkaAnimationBinding Binding, hkaDefaultAnimatedReferenceFrame? Motion)
        Read(HavokBinarySerializer serializer, ReadOnlyMemory<byte> payload)
    {
        using var stream = new MemoryStream(payload.ToArray());
        var root = (hkRootLevelContainer)serializer.Read(stream);
        var container = root.m_namedVariants.Select(v => v.m_variant).OfType<hkaAnimationContainer>().Single();
        var clip = (hkaSplineCompressedAnimation)container.m_animations.Single()!;
        var binding = container.m_bindings.Single()!;
        if (!ReferenceEquals(binding.m_animation, clip) || clip.m_numberOfTransformTracks <= 0
            || clip.m_numberOfTransformTracks > 150 || (binding.m_transformTrackToBoneIndices.Count != 0
                && (binding.m_transformTrackToBoneIndices.Count != clip.m_numberOfTransformTracks
                    || binding.m_transformTrackToBoneIndices.Any(i => i is < 0 or >= 150)))
            || clip.m_numberOfFloatTracks != 0 || binding.m_floatTrackToFloatSlotIndices.Count != 0)
            throw new InvalidDataException($"invalid binding: {clip.m_numberOfTransformTracks} transform tracks, {binding.m_transformTrackToBoneIndices.Count} mapped bones, {clip.m_numberOfFloatTracks} float tracks");
        if (clip.m_numFrames <= 0 || clip.m_numBlocks <= 0 || clip.m_maxFramesPerBlock <= 1
            || !float.IsFinite(clip.m_duration) || clip.m_duration < 0
            || !float.IsFinite(clip.m_frameDuration) || clip.m_frameDuration <= 0
            || !float.IsFinite(clip.m_blockDuration) || clip.m_blockDuration <= 0
            || !float.IsFinite(clip.m_blockInverseDuration) || clip.m_blockInverseDuration <= 0
            || clip.m_blockOffsets.Count != clip.m_numBlocks || clip.m_floatBlockOffsets.Count != clip.m_numBlocks
            || clip.m_maskAndQuantizationSize < 4 * clip.m_numberOfTransformTracks
            || clip.m_blockOffsets[0] != 0 || clip.m_endian != 0)
            throw new InvalidDataException("invalid spline frame count, duration or block table");
        for (int i = 0; i < clip.m_numBlocks; i++)
        {
            uint offset = clip.m_blockOffsets[i];
            uint next = i + 1 < clip.m_numBlocks ? clip.m_blockOffsets[i + 1] : (uint)clip.m_data.Count;
            if (next <= offset || next > clip.m_data.Count
                || clip.m_floatBlockOffsets[i] < clip.m_maskAndQuantizationSize || clip.m_floatBlockOffsets[i] > next - offset)
                throw new InvalidDataException($"invalid spline block {i} extent");
        }
        var motion = (hkaDefaultAnimatedReferenceFrame?)clip.m_extractedMotion;
        if (motion != null && (!float.IsFinite(motion.m_duration) || motion.m_duration < 0
            || !Finite(motion.m_up) || !Finite(motion.m_forward)
            || motion.m_referenceFrameSamples.Count == 0 || !motion.m_referenceFrameSamples.All(Finite)))
            throw new InvalidDataException("invalid extracted motion");
        return (clip, binding, motion);
    }

    private static IEnumerable<short> BoneIndices(hkaAnimation clip, hkaAnimationBinding binding) =>
        binding.m_transformTrackToBoneIndices.Count == 0
            ? Enumerable.Range(0, clip.m_numberOfTransformTracks).Select(i => (short)i)
            : binding.m_transformTrackToBoneIndices;

    private static bool Finite(Vector4 v) =>
        float.IsFinite(v.X) && float.IsFinite(v.Y) && float.IsFinite(v.Z) && float.IsFinite(v.W);
}
