# Stage the audited Windows x64 shared runtime in a new directory beside the app.
param(
    [Parameter(Mandatory)][string] $Destination,
    [string] $Archive = "$PSScriptRoot/../runtime/sdk-20261226.zip",
    [switch] $Sources
)
$ErrorActionPreference = 'Stop'
$archives = @{
    'FB5CFAAAE79A99030C4F906D8B58B6107213960C9CEDAFC9A9AB60FC9AEEACAB' = 'ffmpeg-n8.1.4-49-gaa9f7a5289-win64-lgpl-shared-8.1'
    '80B01360293B119E015F3158E4534F9100E86371AC56B1E013077AA2CEA2DED1' = 'ffmpeg-n8.1-latest-win64-lgpl-shared-8.1'
}
Add-Type -AssemblyName System.IO.Compression.FileSystem
$source = [IO.File]::OpenRead((Resolve-Path -LiteralPath $Archive).Path)
try {
    $folder = $archives[(Get-FileHash -InputStream $source -Algorithm SHA256).Hash]
    if (!$folder) {
        throw 'Unrecognized FFmpeg build. Verify the SDK and licensing before updating the digest.'
    }
    $source.Position = 0
    $zip = [IO.Compression.ZipArchive]::new($source)
    $outDir = (New-Item -ItemType Directory -Path $Destination).FullName
    $files = @('bin/avcodec-62.dll', 'bin/avutil-60.dll', 'bin/swresample-6.dll', 'LICENSE.txt')
    foreach ($file in $files) {
        $entry = $zip.GetEntry("$folder/$file")
        $name = if ($file -eq 'LICENSE.txt') { 'FFmpeg-LICENSE.txt' } else { $entry.Name }
        [IO.Compression.ZipFileExtensions]::ExtractToFile($entry, (Join-Path $outDir $name))
    }
    $options = @()
    if ($Sources) { $options += "--sources" }
    python "$PSScriptRoot/mediaDistribution.py" $outDir @options
    if ($LASTEXITCODE -ne 0) { throw 'FFmpeg source or notice validation failed' }
} finally {
    if ($zip) { $zip.Dispose() }
    $source.Dispose()
}
