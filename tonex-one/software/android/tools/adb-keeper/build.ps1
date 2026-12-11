# Builds adb-keeper.apk (dev tool for the test tablet, never shipped) with the Android SDK's tools.
$ErrorActionPreference = "Stop"
$here = $PSScriptRoot
$sdk = @($env:ANDROID_HOME, $env:ANDROID_SDK_ROOT, (Join-Path $env:LOCALAPPDATA "Android\Sdk")) | Where-Object { $_ -and (Test-Path $_) } | Select-Object -First 1
$bt = (Get-ChildItem (Join-Path $sdk "build-tools") -Directory | Sort-Object { [version]($_.Name -replace '[^0-9.]', '') } | Select-Object -Last 1).FullName
$jar = Join-Path (Get-ChildItem (Join-Path $sdk "platforms") -Directory -Filter "android-*" | Sort-Object { [int]($_.Name -replace '\D', '') } | Select-Object -Last 1).FullName "android.jar"
$out = Join-Path $here "build"; Remove-Item -Recurse -Force $out -ErrorAction SilentlyContinue; New-Item -ItemType Directory -Force "$out\classes", "$out\dex" | Out-Null
& javac --release 11 -encoding UTF-8 -nowarn -classpath $jar -d "$out\classes" (Get-ChildItem -Recurse "$here\src" -Filter *.java).FullName; if ($LASTEXITCODE) { throw "javac" }
& "$bt\d8.bat" --release --min-api 26 --lib $jar --output "$out\dex" (Get-ChildItem -Recurse "$out\classes" -Filter *.class).FullName; if ($LASTEXITCODE) { throw "d8" }
& "$bt\aapt2.exe" link -o "$out\unsigned.apk" -I $jar --manifest "$here\AndroidManifest.xml"; if ($LASTEXITCODE) { throw "aapt2" }
Push-Location "$out\dex"; & jar uf "$out\unsigned.apk" classes.dex; Pop-Location; if ($LASTEXITCODE) { throw "jar" }
& "$bt\zipalign.exe" -f -p 4 "$out\unsigned.apk" "$out\aligned.apk"; if ($LASTEXITCODE) { throw "zipalign" }
& "$bt\apksigner.bat" sign --ks (Join-Path $HOME ".android\debug.keystore") --ks-pass pass:android --key-pass pass:android --ks-key-alias androiddebugkey --out "$out\adb-keeper.apk" "$out\aligned.apk"; if ($LASTEXITCODE) { throw "apksigner" }
Write-Host "Built $out\adb-keeper.apk"
