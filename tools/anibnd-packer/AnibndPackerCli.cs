public static class AnibndPackerCli
{
    public static bool TryRunCleanroom(string[] args)
    {
        switch (args.FirstOrDefault())
        {
            case "--cleanroom-build" when args.Length == 4:
                CleanroomAnibndPipeline.RunBuild(args[1], args[2], args[3]);
                return true;
            case "--cleanroom-compare" when args.Length == 4:
                CleanroomAnibndPipeline.RunCleanroomCompare(args[1], args[2], args[3]);
                return true;
            case "--cleanroom-selftest" when args.Length == 3:
                CleanroomAnibndPipeline.RunSelfTestFromReference(args[1], args[2]);
                return true;
            case "--cleanroom-metadata" when args.Length == 4:
                CleanroomAnibndPipeline.ExportReference(args[1], args[2], args[3], exportClips: false);
                return true;
            case "--cleanroom-clips" when args.Length == 4:
                CleanroomAnibndPipeline.ExportClips(args[1], args[2], args[3]);
                return true;
            case "--cleanroom-templates" when args.Length == 2:
                CleanroomRigExport.WriteTemplates(args[1]);
                return true;
            case "--cleanroom-hkx-audit" when args.Length is 3 or 4:
                CleanroomHkxAudit.AuditDirectory(args[1], args[2], args.Length == 4 ? args[3] : null);
                return true;
            case "--cleanroom-rig" when args.Length == 3:
                CleanroomRigExport.Run(args[1], args[2]);
                return true;
            case string option when option.StartsWith("--cleanroom-", StringComparison.Ordinal):
                throw new ArgumentException($"Invalid cleanroom command or argument count: {option}");
            default:
                return false;
        }
    }
}
