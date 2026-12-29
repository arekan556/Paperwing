"""Build and verify a local Paperwing test APK with an existing Android SDK.

No network access or Gradle required. Never use the disposable debug key for
a store upload. The APK and the test key must stay outside the source tree.
"""
from __future__ import annotations

import argparse
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
from zipfile import ZipFile

ROOT = Path(__file__).resolve().parents[1]
MODULE = ROOT / "mobile/android/app/src"
MAIN = MODULE / "main"
PACKAGE = "app.paperwing.mobile"
API, MIN_API = 35, 26


def invoke(*args: object) -> None:
    subprocess.run([str(a) for a in args], check=True)


def preview(sdk: Path, output: Path, keys: Path) -> None:
    suffix = ".exe" if os.name == "nt" else ""
    android = sdk / f"platforms/android-{API}/android.jar"
    versions = [sdk / "build-tools" / v for v in ("35.0.1", "35.0.0")]
    tools = next((v for v in versions if v.is_dir()), versions[0])
    aapt = tools / ("aapt2" + suffix)
    signer = tools / "lib/apksigner.jar"
    d8 = tools / "lib/d8.jar"
    align = tools / ("zipalign" + suffix)
    for item in (android, aapt, signer, d8, align):
        if not item.is_file():
            raise SystemExit(f"Missing Android SDK tool or library: {item}")
    for name in ("java", "javac", "keytool"):
        if not shutil.which(name):
            raise SystemExit(f"Add the JDK to PATH ({name} missing)")
    if output.is_relative_to(ROOT) and not output.is_relative_to(ROOT / "dist"):
        raise SystemExit("Use dist or an output directory outside the project")
    if keys.is_relative_to(ROOT) or keys.is_relative_to(output):
        raise SystemExit("Keep the debug keystore outside the project and output directory")
    output.mkdir(parents=True, exist_ok=True)
    final = output / "Paperwing-Android-preview.apk"
    if final.exists() or final.is_symlink():
        raise FileExistsError(f"Choose a new build directory: {final}")
    with tempfile.TemporaryDirectory(prefix="paperwing-apk-") as t:
        work = Path(t)
        generated, classes, dex, tests = (work / n for n in ("res", "classes", "dex", "tests"))
        for p in (generated, classes, dex, tests):
            p.mkdir()
        src = MAIN / "java" / PACKAGE.replace(".", "/")
        test = MODULE / "test/java" / PACKAGE.replace(".", "/")
        invoke("javac", "-encoding", "UTF-8", "--release", "8", "-d", tests,
               src / "Core.java", test / "CoreTest.java")
        invoke("java", "-ea", "-cp", tests, PACKAGE + ".CoreTest")
        manifest = work / "AndroidManifest.xml"
        xml = (MAIN / "AndroidManifest.xml").read_text(encoding="utf-8")
        manifest.write_text(xml.replace("<manifest ", '<manifest package="' + PACKAGE + '" ', 1),
                            encoding="utf-8")
        resources = work / "res.zip"
        unaligned, aligned, package = (work / n for n in ("raw.apk", "aligned.apk", "test.apk"))
        invoke(aapt, "compile", "--dir", MAIN / "res", "-o", resources)
        invoke(aapt, "link", "-I", android, "--manifest", manifest, "--java", generated,
               "--min-sdk-version", MIN_API, "--target-sdk-version", API,
               "--version-code", "1", "--version-name", "1.0.0", "-o", unaligned, resources)
        sources = sorted(src.rglob("*.java")) + sorted(generated.rglob("*.java"))
        invoke("javac", "-encoding", "UTF-8", "--release", "17", "-cp", android,
               "-d", classes, *sources)
        classjar = work / "app.jar"
        with ZipFile(classjar, "x") as z:
            for path in sorted(classes.rglob("*.class")):
                z.write(path, path.relative_to(classes).as_posix())
        invoke("java", "-cp", d8, "com.android.tools.r8.D8", "--lib", android, "--min-api",
               MIN_API, "--release", "--output", dex, classjar)
        with ZipFile(unaligned, "a") as z:
            for path in sorted(dex.glob("*.dex")):
                z.write(path, path.name)
        invoke(align, "-f", "4", unaligned, aligned)
        keys.mkdir(parents=True, exist_ok=True, mode=0o700)
        key = keys / "paperwing-preview.p12"
        if key.is_symlink():
            raise SystemExit("Invalid test key path")
        if not key.exists():
            invoke("keytool", "-genkeypair", "-keystore", key, "-storetype", "PKCS12",
                   "-alias", "androiddebugkey", "-keyalg", "RSA", "-keysize", "2048",
                   "-validity", "3650", "-storepass", "android", "-keypass", "android",
                   "-dname", "CN=Android Debug,O=Android,C=US")
        invoke("java", "-jar", signer, "sign", "--ks", key, "--ks-key-alias", "androiddebugkey",
               "--ks-pass", "pass:android", "--v4-signing-enabled", "false",
               "--out", package, aligned)
        invoke("java", "-jar", signer, "verify", "--verbose", package)
        invoke(align, "-c", "4", package)
        with ZipFile(package) as z:
            if z.testzip() or not {"AndroidManifest.xml", "classes.dex", "resources.arsc"} <= set(z.namelist()):
                raise SystemExit("Invalid APK contents")
        with final.open("xb") as dest, package.open("rb") as source:
            shutil.copyfileobj(source, dest)
        print(final)


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("--sdk", type=Path, default=os.getenv("ANDROID_HOME") or os.getenv("ANDROID_SDK_ROOT"))
    cli.add_argument("--output", type=Path, default=ROOT / "dist/android")
    cli.add_argument("--test-keys", type=Path, default=Path.home() / ".android/paperwing-preview")
    args = cli.parse_args()
    if args.sdk is None:
        cli.error("Set ANDROID_HOME or supply --sdk")
    preview(args.sdk.resolve(), args.output.resolve(), args.test_keys.resolve())
