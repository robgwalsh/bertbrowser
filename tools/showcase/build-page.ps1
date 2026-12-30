<#
.SYNOPSIS
    Writes the feature page into site/dist from showcase.json, site/template.html and a folder of captures.
    tools/showcase.ps1 runs it; by hand it rebuilds the page without taking the pictures again.
#>
[CmdletBinding()]
param([string] $Pictures = (Join-Path $PSScriptRoot '..\..\out\showcase'))
$ErrorActionPreference = 'Stop'
$repo = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path
$Pictures = (Resolve-Path $Pictures).Path
$site = Join-Path $repo 'site'
$dist = Join-Path $site 'dist'
$manifest = Get-Content (Join-Path $PSScriptRoot 'showcase.json') -Raw | ConvertFrom-Json
$ids = @($manifest.scenes.id) + @($manifest.themes | ForEach-Object { "theme-$_" })
$missing = @($ids | Where-Object { -not (Test-Path (Join-Path $Pictures "$_.png")) })
if ($missing) { throw "No picture for: $($missing -join ', '). Run tools/showcase.ps1 without -Only." }

# ---- the app's own theme colours, read from its catalogue ----
$source = [IO.File]::ReadAllText((Join-Path $repo 'src\crates\bb-theming\src\catalog.rs'))
$consts = @{}
foreach ($m in [regex]::Matches($source, 'const (\w+): &str = "(#\w+)";')) { $consts[$m.Groups[1].Value] = $m.Groups[2].Value }
$sheets = @{}
foreach ($m in [regex]::Matches($source, '(?s)Sheet = Sheet \{\s*id: "([^"]+)",\s*name: "([^"]+)",\s*base: (?:None|Some\("([^"]+)"\)),(.*?)\n\};')) {
    $colors = @{}
    foreach ($c in [regex]::Matches($m.Groups[4].Value, '\(T::(\w+),\s*(?:"(#\w+)"|(\w+))\)')) {
        $colors[$c.Groups[1].Value] = if ($c.Groups[2].Success) { $c.Groups[2].Value } else { $consts[$c.Groups[3].Value] }
    }
    $sheets[$m.Groups[1].Value] = @{ Name = $m.Groups[2].Value; Base = $m.Groups[3].Value; Colors = $colors }
}
function Get-Color([string] $theme, [string] $token) {
    for ($t = $theme; $t; $t = $sheets[$t].Base) {
        if (-not $sheets.ContainsKey($t)) { throw "catalog.rs has no theme '$t'" }
        if ($hex = $sheets[$t].Colors[$token]) {
            # The app writes #AARRGGBB, CSS #RRGGBBAA.
            return $(if ($hex.Length -eq 9) { "#$($hex.Substring(3))$($hex.Substring(1, 2))" } else { $hex })
        }
    }
    throw "theme '$theme' has no $token"
}
$vars = [ordered]@{
    window = 'WindowBackground'; panel = 'SurfaceBackground'; line = 'BorderDefault'; text = 'TextPrimary'; soft = 'TextSecondary'
    accent = 'AccentBackground'; 'on-accent' = 'AccentForeground'; focus = 'BorderFocus'; hover = 'ListHoverBackground'
    selected = 'ListSelectedBackground'; 'selected-text' = 'ListSelectedForeground'
}
$css = foreach ($t in $manifest.themes) {
    "[data-theme=`"$t`"] { " + (($vars.GetEnumerator() | ForEach-Object { "--$($_.Key): $(Get-Color $t $_.Value);" }) -join ' ') + ' }'
}

# ---- pictures: the capture itself for the viewer, two JPEGs for the page ----
if (Test-Path $dist) { Remove-Item $dist -Recurse -Force }
$img = (New-Item -ItemType Directory -Force (Join-Path $dist 'img')).FullName
$sizes = @{}
$ids | ForEach-Object -ThrottleLimit 4 -Parallel {
    Add-Type -AssemblyName System.Drawing
    $from = [Drawing.Image]::FromFile((Join-Path $using:Pictures "$_.png"))
    try {
        $jpeg = [Drawing.Imaging.ImageCodecInfo]::GetImageEncoders() | Where-Object MimeType -EQ 'image/jpeg'
        $how = [Drawing.Imaging.EncoderParameters]::new(1)
        $how.Param[0] = [Drawing.Imaging.EncoderParameter]::new([Drawing.Imaging.Encoder]::Quality, [long]90)
        foreach ($width in 1200, 2000) {
            $w = [Math]::Min($width, $from.Width); $h = [int]($from.Height * $w / $from.Width)
            $to = [Drawing.Bitmap]::new($w, $h, [Drawing.Imaging.PixelFormat]::Format24bppRgb)
            $g = [Drawing.Graphics]::FromImage($to)
            $g.InterpolationMode = 'HighQualityBicubic'; $g.PixelOffsetMode = 'HighQuality'
            $g.DrawImage($from, 0, 0, $w, $h)
            $g.Dispose()
            $to.Save((Join-Path $using:img "$_-$width.jpg"), $jpeg, $how)
            $to.Dispose()
        }
        [pscustomobject]@{ Id = $_; W = $from.Width; H = $from.Height }
    } finally { $from.Dispose() }
} | ForEach-Object { $sizes[$_.Id] = $_ }
foreach ($s in $manifest.scenes) { Copy-Item (Join-Path $Pictures "$($s.id).png") $img }
Copy-Item (Join-Path $repo 'src\app\app\app.ico') (Join-Path $dist 'favicon.ico')

# ---- the page ----
function ConvertTo-Html5([string] $s) { [Net.WebUtility]::HtmlEncode($s) }
$tree = foreach ($g in $manifest.groups) {
    "<details open><summary data-to=`"#$($g.id)`">$(ConvertTo-Html5 $g.title)</summary><ul>"
    foreach ($s in $manifest.scenes | Where-Object group -EQ $g.id) { "<li><a href=`"#$($s.id)`">$(ConvertTo-Html5 $s.nav)</a></li>" }
    '</ul></details>'
}
$swatches = foreach ($t in $manifest.themes) {
    "<label><input type=`"radio`" name=`"theme`" value=`"$t`"><i data-theme=`"$t`"></i>$(ConvertTo-Html5 $sheets[$t].Name)</label>"
}
$sections = foreach ($g in $manifest.groups) {
    "<section id=`"$($g.id)`"><h2>$(ConvertTo-Html5 $g.title)</h2><div class=`"shots`">"
    foreach ($s in $manifest.scenes | Where-Object group -EQ $g.id) {
        $z = $sizes[$s.id]
        # A dialog is smaller than the window: shown whole on the panel colour, never blown up.
        $small = if ($z.W -lt 2800) { ' small' } else { '' }
        "<article class=`"shot$small`" id=`"$($s.id)`"><a class=`"frame`" href=`"img/$($s.id).png`"><img loading=`"lazy`" src=`"img/$($s.id)-1200.jpg`" srcset=`"img/$($s.id)-1200.jpg 1200w, img/$($s.id)-2000.jpg 2000w`" sizes=`"(max-width: 42rem) 100vw, 50vw`" width=`"$($z.W)`" height=`"$($z.H)`" alt=`"$(ConvertTo-Html5 $s.alt)`"></a><h3>$(ConvertTo-Html5 $s.title)</h3><p>$(ConvertTo-Html5 $s.caption)</p></article>"
    }
    '</div></section>'
}
$html = [IO.File]::ReadAllText((Join-Path $site 'template.html'))
foreach ($part in @{ themes = $css; tree = $tree; swatches = $swatches; sections = $sections }.GetEnumerator()) {
    if (-not $html.Contains("{{$($part.Key)}}")) { throw "site/template.html has no {{$($part.Key)}}" }
    $html = $html.Replace("{{$($part.Key)}}", ($part.Value -join "`n"))
}
[IO.File]::WriteAllText((Join-Path $dist 'index.html'), $html)
$bytes = (Get-ChildItem $dist -Recurse -File | Measure-Object Length -Sum).Sum
Write-Host ('page in {0} ({1:N0} MB)' -f $dist, ($bytes / 1MB))
