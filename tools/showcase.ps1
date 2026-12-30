<#
.SYNOPSIS
    Takes the README's highlight pictures and the feature page's, and writes both.

.DESCRIPTION
    Builds the demo drive (tools/showcase/demo-tree.ps1), maps it to a spare letter for the length of the run,
    photographs every scene in tools/showcase/showcase.json through the offscreen harness, and then writes
      docs/images/showcase/*.png   the highlights (committed)
      README.md                    the block between the showcase markers
      site/dist/                   the feature page and all its pictures (not committed)
    Nothing is written unless every scene passed. Raw captures and logs stay in out\showcase.

    Scenes marked "writes" change the demo drive, so they run last and one at a time; the rest run side by side.

.EXAMPLE
    pwsh tools/showcase.ps1
    pwsh tools/showcase.ps1 -Only panes,search      # captures only; look at them in out\showcase
#>
[CmdletBinding()]
param(
    [string[]] $Only = @(),
    [switch] $HighlightsOnly,
    [switch] $SkipReadme,
    [ValidateRange(1, 8)] [int] $Parallel = 4,
    [string] $Harness = (Join-Path $PSScriptRoot '..\out\release\harness\bb-harness.exe')
)
$ErrorActionPreference = 'Stop'
$repo = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
$here = Join-Path $PSScriptRoot 'showcase'
$out = Join-Path $repo 'out\showcase'
$drive = 'Q:'   # every scene says Q:\

if (-not (Test-Path $Harness)) { throw "No harness at $Harness. Run: pwsh .\build.ps1 -Config release" }
$Harness = (Resolve-Path $Harness).Path
$newest = Get-ChildItem (Join-Path $repo 'src'), (Join-Path $repo 'harness') -Recurse -File -Include *.rs, *.cpp, *.h, *.inc |
    Where-Object FullName -NotMatch '\\tests\\' | Sort-Object LastWriteTime | Select-Object -Last 1
if ($newest.LastWriteTime -gt (Get-Item $Harness).LastWriteTime) {
    Write-Warning "$($newest.Name) is newer than the harness: these pictures will not show that change. Rebuild with pwsh .\build.ps1 -Config release"
}

$manifest = Get-Content (Join-Path $here 'showcase.json') -Raw | ConvertFrom-Json
$Only = @($Only | ForEach-Object { $_ -split ',' } | Where-Object { $_ })
$jobs = @($manifest.scenes | ForEach-Object {
        [pscustomobject]@{ Id = $_.id; Script = "$($_.id).bbs"; Theme = $_.theme; Size = $_.size; Writes = [bool]$_.writes; Highlight = $_.highlight }
    })
# One picture, taken once in each of the page's themes.
$jobs += @($manifest.themes | ForEach-Object {
        [pscustomobject]@{ Id = "theme-$_"; Script = 'theme.bbs'; Theme = $_; Size = '1440x900'; Writes = $false; Highlight = $null }
    })
$Only = @($Only | ForEach-Object { $_ -split ',' } | Where-Object { $_ })   # `pwsh -File` passes one string
if ($Only) {
    $unknown = $Only | Where-Object { $_ -notin $jobs.Id }
    if ($unknown) { throw "No such scene: $($unknown -join ', ')" }
    $jobs = @($jobs | Where-Object Id -In $Only)
} elseif ($HighlightsOnly) { $jobs = @($jobs | Where-Object Highlight) }

if (Test-Path "$drive\") { throw "$drive is in use. Free it (subst $drive /D, if an earlier run left it) and run again." }
$demo = Join-Path ([IO.Path]::GetTempPath()) "bertbrowser-showcase-$PID"
# A partial run keeps the other pictures.
$stale = if ($Only) { $Only | ForEach-Object { Join-Path $out $_; Join-Path $out "$_.png" } } else { $out }
$stale | Where-Object { Test-Path $_ } | Remove-Item -Recurse -Force
New-Item -ItemType Directory -Force $out | Out-Null

$shoot = {
    $job = $_
    $dir = Join-Path $using:out $job.Id
    New-Item -ItemType Directory -Force $dir | Out-Null
    $log = Join-Path $dir 'harness.log'
    $watch = [Diagnostics.Stopwatch]::StartNew()
    # common.bbs and then the scene, as one script.
    $script = Join-Path $dir 'scene.bbs'
    Get-Content (Join-Path $using:here 'scenes\common.bbs'), (Join-Path $using:here "scenes\$($job.Script)") | Set-Content $script
    & $using:Harness --script $script --out $dir --sandbox "$($using:drive)\" `
        --drive "$($using:drive)\=Data=241700000000" --dpi 192 --file-thumbnails --size $job.Size --theme $job.Theme `
        --timeout 60 *> $log
    $code = $LASTEXITCODE
    $made = Join-Path $dir ($job.Script -replace '\.bbs$', '.png')
    if ($code -eq 0 -and -not (Test-Path $made)) { $code = 'no picture' }
    if ($code -eq 0) { Move-Item $made (Join-Path $using:out "$($job.Id).png") -Force }
    [pscustomobject]@{ Id = $job.Id; Code = $code; Seconds = $watch.Elapsed.TotalSeconds; Log = $log }
}
try {
    & (Join-Path $here 'demo-tree.ps1') -Root $demo
    subst $drive $demo
    if ($LASTEXITCODE) { throw "could not map $drive" }
    $results = @($jobs | Where-Object { -not $_.Writes } | ForEach-Object -Parallel $shoot -ThrottleLimit $Parallel)
    $results += @($jobs | Where-Object Writes | ForEach-Object -Parallel $shoot -ThrottleLimit 1)
} finally {
    if ((subst) -match "^$drive.*bertbrowser-showcase-$PID") { subst $drive /D }
    if (Test-Path $demo) { Remove-Item $demo -Recurse -Force -ErrorAction Continue }
}

$failed = @($results | Where-Object Code -NE 0)
foreach ($r in $results) {
    '{0,-24} {1,-10} {2,5:N1}s' -f $r.Id, $(if ($r.Code -eq 0) { 'ok' } else { 'FAILED' }), $r.Seconds | Write-Host
}
foreach ($r in $failed) {
    Write-Host "--- $($r.Id) ($($r.Code)): $($r.Log)"
    Get-Content $r.Log -Tail 6 | ForEach-Object { Write-Host "    $_" }
}
if ($failed) { Write-Host "$($failed.Count) of $($results.Count) failed; the README and the page were not touched."; exit 1 }
Write-Host "$($results.Count) pictures in $out"
if ($Only) { return }

# ---- the highlights and the README ----
$highlights = @($manifest.scenes | Where-Object highlight | Sort-Object highlight)
if (-not $SkipReadme) {
    $images = Join-Path $repo 'docs\images\showcase'
    New-Item -ItemType Directory -Force $images | Out-Null
    Get-ChildItem $images -Filter *.png | Where-Object BaseName -NotIn $highlights.id | Remove-Item
    foreach ($h in $highlights) { Copy-Item (Join-Path $out "$($h.id).png") $images -Force }

    $cells = foreach ($h in $highlights) {
        $src = "docs/images/showcase/$($h.id).png"
        $alt = [Net.WebUtility]::HtmlEncode($h.alt)
        "<td width=`"50%`" align=`"center`" valign=`"top`">`n<a href=`"$src`"><img src=`"$src`" alt=`"$alt`"></a><br>`n<sub>$([Net.WebUtility]::HtmlEncode($h.title))</sub>`n</td>"
    }
    $rows = for ($i = 0; $i -lt $cells.Count; $i += 2) { "<tr>`n$($cells[$i..[Math]::Min($i + 1, $cells.Count - 1)] -join "`n")`n</tr>" }
    $block = "<!-- showcase:begin (written by tools/showcase.ps1) -->`n<table>`n$($rows -join "`n")`n</table>`n<!-- showcase:end -->"
    $readme = Join-Path $repo 'README.md'
    $text = [IO.File]::ReadAllText($readme)
    $crlf = $text.Contains("`r`n")
    $text = $text.Replace("`r`n", "`n")
    $marks = [regex]'(?s)<!-- showcase:begin.*?<!-- showcase:end -->'
    if (-not $marks.IsMatch($text)) { throw 'README.md has lost its showcase:begin / showcase:end markers' }
    $text = $marks.Replace($text, [Text.RegularExpressions.MatchEvaluator] { $block }, 1)
    if ($crlf) { $text = $text.Replace("`n", "`r`n") }
    [IO.File]::WriteAllText($readme, $text)
}
if (-not $HighlightsOnly) { & (Join-Path $here 'build-page.ps1') -Pictures $out }
