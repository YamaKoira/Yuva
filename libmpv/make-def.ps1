# Writes mpv.def by listing the functions libmpv-2.dll exports.
# Needs dumpbin, so run it from the "x64 Native Tools Command Prompt for VS".
$dll = Join-Path $PSScriptRoot 'libmpv-2.dll'
$lines = & dumpbin /exports $dll

$names = foreach ($line in $lines) {
    # ordinal  hint  RVA  name
    if ($line -match '^\s+\d+\s+[0-9A-Fa-f]+\s+[0-9A-Fa-f]{8}\s+(mpv_\S+)') {
        $Matches[1]
    }
}

if (-not $names) {
    Write-Error 'No mpv_ exports found in libmpv-2.dll'
    exit 1
}

$def = @('LIBRARY libmpv-2.dll', 'EXPORTS') + $names
Set-Content -Path (Join-Path $PSScriptRoot 'mpv.def') -Value $def -Encoding ASCII
Write-Host ("Wrote mpv.def with {0} exports" -f @($names).Count)
