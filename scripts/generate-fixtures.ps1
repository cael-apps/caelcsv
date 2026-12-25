[CmdletBinding()]
param(
    [string]$OutDir = ""
)

$ErrorActionPreference = "Stop"

if ([string]::IsNullOrWhiteSpace($OutDir)) {
    $OutDir = [System.IO.Path]::Combine($PSScriptRoot, "..", "fixtures", "generated")
}

$hostileDir = Join-Path $OutDir "hostile"
New-Item -ItemType Directory -Force -Path $OutDir | Out-Null
New-Item -ItemType Directory -Force -Path $hostileDir | Out-Null

$utf8NoBom = New-Object System.Text.UTF8Encoding($false)
$utf8Bom   = New-Object System.Text.UTF8Encoding($true)

# 1. large-500k.csv: header + 500,000 rows = 500,001 lines
$largePath = Join-Path $OutDir "large-500k.csv"
$rng = New-Object System.Random(20261225)
$regions = @("north", "south", "east", "west", "central")
$categories = @("hardware", "software", "services", "logistics", "research")
$statuses = @("active", "pending", "archived", "verified")

$sw = New-Object System.IO.StreamWriter($largePath, $false, $utf8NoBom, 65536)
$sw.NewLine = "`n"
try {
    $sw.WriteLine("id,region,category,status,amount,score,notes")
    for ($i = 1; $i -le 500000; $i++) {
        $reg = $regions[$rng.Next($regions.Length)]
        $cat = $categories[$rng.Next($categories.Length)]
        $st  = $statuses[$rng.Next($statuses.Length)]
        $amt = [Math]::Round(($rng.NextDouble() * 9999.99), 2).ToString("F2", [System.Globalization.CultureInfo]::InvariantCulture)
        $scr = $rng.Next(0, 101)
        $sw.Write($i)
        $sw.Write(",")
        $sw.Write($reg)
        $sw.Write(",")
        $sw.Write($cat)
        $sw.Write(",")
        $sw.Write($st)
        $sw.Write(",")
        $sw.Write($amt)
        $sw.Write(",")
        $sw.Write($scr)
        $sw.Write(",synthetic row ")
        $sw.WriteLine($i)
    }
} finally {
    $sw.Dispose()
}

# 2. hostile/crlf-bom-quotes.csv: UTF-8 BOM + CRLF + multiline quoted fields + "" escapes + ragged rows
$crlfPath = Join-Path $hostileDir "crlf-bom-quotes.csv"
$crlfContent = @(
    'id,title,description,extra'
    '1,"Quoted, comma","Line one'
    'Line two with ""escaped"" quotes",ok'
    '2,"Short ragged row"'
    '3,"Too","many","columns","here","extra_col"'
    '4,"Trailing spaces   ","""Leading quote""",end'
) -join "`r`n"
$crlfContent += "`r`n"
[System.IO.File]::WriteAllText($crlfPath, $crlfContent, $utf8Bom)

# 3. hostile/formula-injection.csv: =CMD(...), +1+1, -2+3, @SUM(...), \t=1
$formulaPath = Join-Path $hostileDir "formula-injection.csv"
$tab = [char]0x09
$cr  = [char]0x0D
$formulaLines = @(
    "id,payload,notes"
    '1,"=CMD(''/C calc'')",equals-cmd'
    '2,+1+1,plus-prefix'
    '3,-2+3,minus-prefix'
    '4,"@SUM(1,1)",at-prefix'
    ("5," + '"' + $tab + '=1+1"' + ",tab-equals-prefix")
    ("6," + '"' + $cr + '=HYPERLINK(""https://example.invalid"",""click"")"' + ",cr-equals-prefix")
    '7,"''=1+1",single-quote-prefix'
) -join "`n"
$formulaLines += "`n"
[System.IO.File]::WriteAllText($formulaPath, $formulaLines, $utf8NoBom)

# 4. hostile/bidi-and-xss.csv: U+202E, </script><script>, multibyte UTF-8
$bidiPath = Join-Path $hostileDir "bidi-and-xss.csv"
$rlo = [char]0x202E
$lri = [char]0x2066
$pdi = [char]0x2069
$rocket = [char]::ConvertFromUtf32(0x1F680)
$cjk = ([char]0x65E5) + ([char]0x672C) + ([char]0x8A9E)
$accented = ([char]0x00E9) + ([char]0x00FC) + ([char]0x00F1)

$bidiLines = @(
    "id,label,payload"
    ("1,bidi-rlo," + '"' + "report_" + $rlo + "gnp.exe" + '"')
    ("2,bidi-isolate," + '"' + $lri + "hidden_direction" + $pdi + '"')
    '3,script-breakout,"</script><script>alert(1)</script>"'
    '4,event-handler,"<img src=x onerror=alert(1)>"'
    ("5,multibyte-utf8," + '"' + $cjk + " " + $accented + " " + $rocket + '"')
) -join "`n"
$bidiLines += "`n"
[System.IO.File]::WriteAllText($bidiPath, $bidiLines, $utf8NoBom)

# 5. hostile/malformed-invalid-utf8.csv: unclosed quote + 0xFF
$malformedPath = Join-Path $hostileDir "malformed-invalid-utf8.csv"
$headerAndPrefix = $utf8NoBom.GetBytes("id,col_a,col_b`n1,ok,")
$badTail = [byte[]]@(0x22, 0x75, 0x6E, 0x63, 0x6C, 0x6F, 0x73, 0x65, 0x64, 0x20, 0xFF, 0xFE, 0x2C, 0x61, 0x66, 0x74, 0x65, 0x72, 0x0A)
$allBytes = New-Object byte[] ($headerAndPrefix.Length + $badTail.Length)
[System.Buffer]::BlockCopy($headerAndPrefix, 0, $allBytes, 0, $headerAndPrefix.Length)
[System.Buffer]::BlockCopy($badTail, 0, $allBytes, $headerAndPrefix.Length, $badTail.Length)
[System.IO.File]::WriteAllBytes($malformedPath, $allBytes)

Write-Output "Generated synthetic and hostile CSV fixtures in $OutDir"
