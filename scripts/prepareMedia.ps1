# Stage the audited Windows x64 shared runtime in a new directory beside the app.
param(
    [Parameter(Mandatory)][string] $Destination,
    [string] $Archive = "$PSScriptRoot/../runtime/ffmpeg-n8.1-latest-win64-lgpl-shared-8.1.zip"
)
$ErrorActionPreference = 'Stop'
$expected = '80B01360293B119E015F3158E4534F9100E86371AC56B1E013077AA2CEA2DED1'
Add-Type -AssemblyName System.IO.Compression.FileSystem
$source = [IO.File]::OpenRead((Resolve-Path -LiteralPath $Archive).Path)
try {
    if ((Get-FileHash -InputStream $source -Algorithm SHA256).Hash -ne $expected) {
        throw 'Unrecognized FFmpeg build. Verify the SDK and licensing before updating the digest.'
    }
    $source.Position = 0
    $zip = [IO.Compression.ZipArchive]::new($source)
    $outDir = (New-Item -ItemType Directory -Path $Destination).FullName
    $files = @('bin/avcodec-62.dll', 'bin/avutil-60.dll', 'bin/swresample-6.dll', 'LICENSE.txt')
    foreach ($file in $files) {
        $entry = $zip.GetEntry("ffmpeg-n8.1-latest-win64-lgpl-shared-8.1/$file")
        $name = if ($file -eq 'LICENSE.txt') { 'FFmpeg-LICENSE.txt' } else { $entry.Name }
        [IO.Compression.ZipFileExtensions]::ExtractToFile($entry, (Join-Path $outDir $name))
    }
    Get-ChildItem -LiteralPath $outDir -File | Get-FileHash | ForEach-Object {
        "$($_.Hash)  $([IO.Path]::GetFileName($_.Path))"
    } | Set-Content -Encoding ascii -LiteralPath (Join-Path $outDir 'FFmpeg-SHA256.txt')
} finally {
    if ($zip) { $zip.Dispose() }
    $source.Dispose()
}
