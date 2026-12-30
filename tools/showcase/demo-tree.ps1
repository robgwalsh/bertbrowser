<#
.SYNOPSIS
    Builds the demo drive the showcase scenes photograph: a believable personal drive with nothing personal in it.

.DESCRIPTION
    Same names, sizes and dates every time, so two runs differ only where the app does. The big videos, disc
    images and albums are sparse files: they report gigabytes and use next to no disk. The project under
    Projects\bertbrowser is this repository's own source.
#>
[CmdletBinding()]
param([Parameter(Mandatory)] [string] $Root)
$ErrorActionPreference = 'Stop'
$repo = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path
if ((Test-Path $Root) -and (Get-ChildItem $Root -Force | Select-Object -First 1)) { throw "$Root is not empty" }
New-Item -ItemType Directory -Force $Root | Out-Null

Add-Type -Namespace Showcase -Name Native -MemberDefinition @'
[DllImport("kernel32.dll", SetLastError = true)]
public static extern bool DeviceIoControl(Microsoft.Win32.SafeHandles.SafeFileHandle h, uint code, System.IntPtr i, uint il,
    System.IntPtr o, uint ol, out uint got, System.IntPtr ov);
'@

function New-Folder([string] $Relative) {
    $full = Join-Path $Root $Relative
    [void][IO.Directory]::CreateDirectory($full)
    $full
}
function New-Text([string] $Relative, [string] $Text) {
    [void](New-Folder (Split-Path $Relative))
    [IO.File]::WriteAllText((Join-Path $Root $Relative), $Text.Replace("`r`n", "`n"))
}
# A file that says it is this big and holds nothing. Never without the sparse flag: that would fill the disk.
function New-Sparse([string] $Relative, [double] $Megabytes) {
    [void](New-Folder (Split-Path $Relative))
    $file = [IO.File]::Open((Join-Path $Root $Relative), 'CreateNew')
    try {
        $got = [uint32]0
        if (-not [Showcase.Native]::DeviceIoControl($file.SafeFileHandle, 0x900C4, 0, 0, 0, 0, [ref]$got, 0)) {
            throw "could not make $Relative sparse; the showcase needs an NTFS temp folder"
        }
        $file.SetLength([long]($Megabytes * 1MB) + ((Split-Path $Relative -Leaf).Length * 7919))
    } finally { $file.Dispose() }
}

# ---- photos ----
$photos = Join-Path $PSScriptRoot 'photos'
foreach ($album in Get-ChildItem $photos -Directory) {
    $to = New-Folder "Photos\$($album.Name)"
    Copy-Item (Join-Path $album.FullName '*.jpg') $to
}
$best = New-Folder 'Photos\Best of 2026'
foreach ($p in 'Iceland\Seljalandsfoss', 'Space\Pillars of Creation', 'Forest\Wild fox', 'Mountains\Still water',
    'Desert\Merzouga', 'Space\Blue Marble', 'Iceland\Arctic fox', 'Mountains\Lake Louise', 'Space\Orion Nebula',
    'Mountains\Cloud mirror', 'Forest\Tall trees', 'Space\Aurora from orbit') {
    Copy-Item (Join-Path $photos "$p.jpg") $best
}
foreach ($n in 1..9) { New-Sparse "Photos\RAW\DSC_0$(4120 + $n * 7).NEF" (46 + $n * 1.7) }
# Copies nobody meant to keep, for the duplicate finder.
foreach ($n in 2, 3, 5, 6, 8) { New-Sparse "Photos\RAW\Card backup\DSC_0$(4120 + $n * 7).NEF" (46 + $n * 1.7) }

# ---- projects ----
$tracked = git -C $repo ls-files -- README.md LICENSE Cargo.toml CMakeLists.txt build.ps1 docs/*.md include `
    src/crates/bb-search src/crates/bb-files src/crates/bb-paths src/crates/bb-preview/src src/app/gfx src/app/ui
foreach ($f in $tracked) {
    $from = Join-Path $repo $f
    if (-not (Test-Path -LiteralPath $from)) { continue }
    $to = Join-Path $Root "Projects\bertbrowser\$($f.Replace('/', '\'))"
    [void][IO.Directory]::CreateDirectory((Split-Path $to))
    [IO.File]::Copy($from, $to)
}
$page = @"
<!doctype html>
<html lang="en">
<head>
  <title>Field Notes</title>
  <link rel="stylesheet" href="css/site.css">
</head>
<body>
  <h1>Field Notes</h1>
  <p>Walks, weather and the odd fox.</p>
</body>
</html>
"@
$css = @"
:root {
  --ink: #1d2b36;
  --paper: #fbfaf7;
  --accent: #2f6f8f;
}

body {
  margin: 0 auto;
  max-width: 44rem;
  color: var(--ink);
  background: var(--paper);
  font: 1.05rem/1.6 system-ui;
}

h1 {
  color: var(--accent);
}
"@
foreach ($side in 'Projects\field-notes', 'Backups\field-notes') {
    New-Text "$side\index.html" $page
    New-Text "$side\css\site.css" $css
    New-Text "$side\js\search.js" "export const find = (q, posts) => posts.filter(p => p.title.includes(q));`n"
    New-Text "$side\posts\2026-09-arctic-fox.md" "# An arctic fox`n`nIt sat ten metres away and watched us eat lunch.`n"
    New-Text "$side\posts\2026-06-seljalandsfoss.md" "# Behind the waterfall`n`nBring a waterproof.`n"
    New-Text "$side\package.json" "{ `"name`": `"field-notes`", `"version`": `"1.4.0`" }`n"
    New-Text "$side\robots.txt" "User-agent: *`nAllow: /`n"
}
New-Text 'Projects\field-notes\css\site.css' ($css.Replace('#2f6f8f', '#b4532a').Replace('44rem', '48rem') + "`na:hover {`n  text-decoration-thickness: 2px;`n}`n")
New-Text 'Projects\field-notes\index.html' ($page.Replace('  <p>Walks', "  <nav><a href=`"/posts`">All posts</a></nav>`n  <p>Walks"))
New-Text 'Projects\field-notes\posts\2026-11-merzouga.md' "# Dunes at dawn`n`nStart walking an hour before sunrise.`n"
New-Text 'Projects\field-notes\js\gallery.js' "export const next = (i, n) => (i + 1) % n;`n"
New-Text 'Backups\field-notes\js\carousel.js' "// Replaced by gallery.js`n"

# ---- everything else ----
New-Text 'Documents\Travel\Iceland itinerary.md' "# Iceland, ten days`n`n- Day 1: Reykjavik`n- Day 2: Seljalandsfoss and Skogafoss`n- Day 3: Vik`n"
New-Text 'Documents\Travel\Packing list.txt' "Boots`nHead torch`nSpare batteries`nWaterproof`n"
New-Text 'Documents\Home\Boiler service.txt' "Next service due in October.`n"
New-Text 'Documents\Home\Garden plan.md' "# Garden`n`nMove the apple tree before spring.`n"
New-Text 'Documents\Budget 2026.csv' "Month,Income,Spending`nJan,4200,3110`nFeb,4200,2980`nMar,4350,3405`n"
New-Text 'Documents\Reading list.md' "# Reading list`n`n1. The Peregrine`n2. Longitude`n3. Annals of the Former World`n"
foreach ($n in 1..8) { New-Sparse "Documents\Manuals\Manual $n.pdf" (2.1 + $n * 1.3) }
$albums = [ordered]@{ 'Harbour Lights' = 9; 'Low Tide' = 11; 'Northern Line' = 8; 'Paper Moons' = 10; 'Slow Weather' = 12 }
foreach ($a in $albums.Keys) { foreach ($n in 1..$albums[$a]) { New-Sparse ("Music\$a\{0:00} - Track {0}.flac" -f $n) (24 + ($n * 13) % 19) } }
New-Sparse 'Videos\Drone\Glacier flyover 4K.mp4' 8420
New-Sparse 'Videos\Drone\Dunes at dawn 4K.mp4' 6150
New-Sparse 'Videos\Drone\Coast road.mp4' 3275
New-Sparse 'Videos\Edits\Iceland final cut.mov' 14200
New-Sparse 'Videos\Edits\Iceland rough cut.mov' 11800
New-Sparse 'Videos\Timelapse\Night sky.mp4' 5230
New-Sparse 'Videos\Timelapse\Harbour.mp4' 2140
New-Sparse 'Backups\Laptop 2026-11.vhdx' 38200
New-Sparse 'Backups\Laptop 2026-06.vhdx' 31500
New-Sparse 'Backups\Phone 2026-10.zip' 9350
New-Sparse 'Virtual Machines\Dev sandbox\disk.vhdx' 24600
New-Sparse 'Virtual Machines\Retro PC\disk.vhdx' 6900
New-Sparse 'Downloads\ubuntu-26.04-desktop-amd64.iso' 6010
New-Sparse 'Downloads\blender-5.2-windows-x64.msi' 412
New-Sparse 'Downloads\map-tiles.zip' 1840
Copy-Item (Join-Path $photos 'Forest\Wild fox.jpg') (Join-Path $Root 'Downloads\fox wallpaper.jpg')
Copy-Item (Join-Path $photos 'Space\Orion Nebula.jpg') (Join-Path $Root 'Downloads\orion (1).jpg')

# ---- dates: from the name, so they are varied and never move ----
function Get-Stamp([string] $Relative) {
    # The two copies of field-notes agree unless the file was edited, which is what Compare looks at.
    $name = $Relative -replace '^(Projects|Backups)\\field-notes', 'field-notes'
    [uint32] $h = 2166136261
    foreach ($c in $name.ToCharArray()) { $h = [uint32]((([uint64]($h -bxor [uint32]$c)) * 16777619) % 4294967296) }
    $stamp = [datetime]::new(2026, 2, 3, 8, 0, 0).AddMinutes($h % 440000)
    # A name that says its month is dated in it.
    if ($name -match '(2026)-(\d\d)') { $stamp = [datetime]::new(2026, [int]$Matches[2], 1 + $h % 27, 8 + $h % 12, $h % 60, 0) }
    if ($Relative -in 'Projects\field-notes\css\site.css', 'Projects\field-notes\index.html') { $stamp = $stamp.AddDays(9) }
    $stamp
}
$all = Get-ChildItem $Root -Recurse -Force
foreach ($f in $all | Where-Object { -not $_.PSIsContainer }) {
    $f.LastWriteTime = $f.CreationTime = Get-Stamp $f.FullName.Substring($Root.Length + 1)
}
# A real archive, made once its contents have their dates.
Compress-Archive (Join-Path $Root 'Projects\field-notes\*') (Join-Path $Root 'Backups\field-notes 1.4.zip')
(Get-Item (Join-Path $Root 'Backups\field-notes 1.4.zip')).LastWriteTime = [datetime]::new(2026, 12, 1, 18, 20, 0)
foreach ($d in Get-ChildItem $Root -Recurse -Directory | Sort-Object { $_.FullName.Length } -Descending) {
    $d.LastWriteTime = $d.CreationTime = Get-Stamp $d.FullName.Substring($Root.Length + 1)
}
