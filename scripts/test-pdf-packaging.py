#!/usr/bin/env python3
"""Offline regressions for PDFium staging and native package validation."""
import hashlib
import importlib.util
import io
import os
import pathlib
import plistlib
import shutil
import struct
import subprocess
import sys
import tarfile
import tempfile
import unittest
import zipfile
from unittest.mock import patch

sys.dont_write_bytecode = True
SCRIPTS = pathlib.Path(__file__).resolve().parent


def module(name):
    spec = importlib.util.spec_from_file_location(name, SCRIPTS / (name + ".py"))
    result = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(result)
    return result


stage = module("stage-pdfium")
native = module("verify-android-native")
linux_elf = module("linux-elf")
framework = module("write-pdfium-framework-plist")


def archive(files):
    result = io.BytesIO()
    with tarfile.open(fileobj=result, mode="w:gz") as output:
        for name, data in files.items():
            entry = tarfile.TarInfo(name)
            entry.size = len(data)
            output.addfile(entry, io.BytesIO(data))
    return result.getvalue()


def elf(alignment=16384):
    data = bytearray(120)
    data[:6] = b"\x7fELF\x02\x01"
    struct.pack_into("<Q", data, 32, 64)
    struct.pack_into("<HH", data, 54, 56, 1)
    struct.pack_into("<I", data, 64, 1)
    struct.pack_into("<Q", data, 112, alignment)
    return bytes(data)


def linux_elf_file(machine, *loads):
    """A little-endian ELF64 header with one program header per (offset, address, alignment)."""
    data = bytearray(64 + 56 * len(loads))
    data[:6] = b"\x7fELF\x02\x01"
    struct.pack_into("<H", data, 18, machine)
    struct.pack_into("<Q", data, 32, 64)
    struct.pack_into("<HH", data, 54, 56, len(loads))
    for index, (offset, address, alignment) in enumerate(loads):
        entry = 64 + 56 * index
        struct.pack_into("<I", data, entry, 1)
        struct.pack_into("<QQ", data, entry + 8, offset, address)
        struct.pack_into("<Q", data, entry + 48, alignment)
    return bytes(data)


class PackagingTests(unittest.TestCase):
    def test_linux_packages_name_and_align_their_elf_files(self):
        x86 = linux_elf_file(62, (0, 0, 4096), (0x1234, 0x2234, 4096))
        arm = linux_elf_file(183, (0, 0, 65536), (0x1234, 0x11234, 65536))
        with tempfile.TemporaryDirectory() as directory:
            root = pathlib.Path(directory)
            package = root / "package"
            (package / "usr/lib").mkdir(parents=True)
            (package / "usr/bin").mkdir()
            (package / "usr/bin/flectar-mail").write_bytes(arm)
            (package / "usr/lib/libpdfium.so").write_bytes(arm)
            (package / "usr/lib/libpdfium.so.0").symlink_to("libpdfium.so")
            (package / "usr/lib/missing.so").symlink_to("nowhere.so")
            (package / "AppRun").write_text("#!/bin/sh\n")
            self.assertEqual(linux_elf.architecture(package / "usr/bin/flectar-mail"), ("aarch64", "arm64", "linux-arm64"))
            self.assertEqual(linux_elf.verify([package]), (linux_elf.MACHINES[183], 2))
            x86_file = root / "x86"
            x86_file.write_bytes(x86)
            self.assertEqual(linux_elf.architecture(x86_file), ("x86_64", "amd64", "linux-x64"))
            self.assertEqual(linux_elf.verify([x86_file]), (linux_elf.MACHINES[62], 1))

            # A Raspberry Pi 5 or 64 KiB kernel cannot map 4 KiB-aligned segments.
            for loads in (((0, 0, 4096),), ((0, 0, 65536), (0x1234, 0x2234, 65536))):
                with self.subTest(loads=loads):
                    (package / "usr/lib/libpdfium.so").write_bytes(linux_elf_file(183, *loads))
                    with self.assertRaisesRegex(ValueError, "libpdfium.so: .*64 KiB pages"):
                        linux_elf.verify([package])
            (package / "usr/lib/libpdfium.so").write_bytes(x86)
            with self.assertRaisesRegex(ValueError, "built for"):
                linux_elf.verify([package])
            (package / "usr/lib/libpdfium.so").write_bytes(linux_elf_file(183))
            with self.assertRaisesRegex(ValueError, "missing ELF load segments"):
                linux_elf.verify([package])

            for data, message in (
                (b"#!/bin/sh\n", "is not an ELF file"),
                (linux_elf_file(243, (0, 0, 65536)), "unsupported ELF machine 243"),
                (b"\x7fELF\x01\x01" + bytes(58), "64-bit"),
                (x86[:64] + x86[64:100], "truncated"),
            ):
                with self.subTest(message=message):
                    x86_file.write_bytes(data)
                    with self.assertRaisesRegex(ValueError, message):
                        linux_elf.architecture(x86_file)
                    with self.assertRaisesRegex(ValueError, message):
                        linux_elf.verify([x86_file])
            empty = root / "empty"
            empty.mkdir()
            with self.assertRaisesRegex(ValueError, "no ELF files"):
                linux_elf.verify([empty])

    def test_cached_archive_is_verified_before_writing(self):
        data = archive({"lib/libpdfium.so": b"library", "LICENSE": b"license", "licenses/notice": b"notice"})
        checksum = hashlib.sha256(data).hexdigest()
        with tempfile.TemporaryDirectory() as directory:
            root = pathlib.Path(directory)
            cache = root / "cache"
            cache.mkdir()
            cached = cache / (checksum + ".tgz")
            cached.write_bytes(data)
            with patch.dict(stage.ASSETS, {"fixture": (checksum, "lib/libpdfium.so")}), patch.object(stage.urllib.request, "urlopen", side_effect=AssertionError("cached staging must be offline")):
                stage.stage("fixture", root / "output", cache)
                self.assertEqual((root / "output/libpdfium.so").read_bytes(), b"library")
                self.assertTrue((root / "output/pdfium-licenses/build.json").is_file())
                cached.write_bytes(b"corrupted archive")
                with self.assertRaisesRegex(ValueError, "checksum mismatch"):
                    stage.stage("fixture", root / "rejected", cache)
                self.assertFalse((root / "rejected").exists())

    def test_archive_traversal_is_rejected(self):
        data = archive({"licenses/../../outside": b"unexpected"})
        checksum = hashlib.sha256(data).hexdigest()
        with tempfile.TemporaryDirectory() as directory:
            root = pathlib.Path(directory)
            with patch.dict(stage.ASSETS, {"fixture": (checksum, "lib/libpdfium.so")}), patch.object(stage.urllib.request, "urlopen", return_value=io.BytesIO(data)):
                with self.assertRaisesRegex(ValueError, "Invalid PDFium archive member"):
                    stage.stage("fixture", root / "output")
            self.assertFalse((root / "outside").exists())

    def test_apk_requires_pdfium_notices_and_aligned_native_libraries(self):
        with tempfile.TemporaryDirectory() as directory:
            apk = pathlib.Path(directory) / "fixture.apk"
            files = {
                "lib/arm64-v8a/libflectar_mail_android.so": elf(),
                "lib/arm64-v8a/libpdfium.so": elf(),
                "assets/licenses/PDFium/arm64-v8a/pdfium-licenses/build.json": b"{}",
                "assets/licenses/PDFium/arm64-v8a/pdfium-licenses/LICENSE": b"license",
            }
            def write(values):
                with zipfile.ZipFile(apk, "w") as output:
                    for name, data in values.items():
                        output.writestr(name, data)
            write(files)
            # This fixture only models load segments. JNI exports are exercised
            # with compiled shared libraries in test-android-jni.py.
            with patch.object(native, "verify_app_libraries"):
                native.verify_apk(apk)
            write({k: v for k, v in files.items() if not k.endswith("libpdfium.so")})
            with self.assertRaisesRegex(ValueError, "missing bundled PDFium"):
                native.verify_apk(apk)
            write({**files, "lib/arm64-v8a/libpdfium.so": elf(4096)})
            with self.assertRaisesRegex(ValueError, "not aligned"):
                native.verify_apk(apk)

    def test_ios_framework_metadata_distinguishes_device_and_simulator(self):
        with tempfile.TemporaryDirectory() as directory:
            path = pathlib.Path(directory) / "Info.plist"
            for simulator in (False, True):
                framework.write(path, simulator)
                info = plistlib.loads(path.read_bytes())
                self.assertEqual(info["CFBundleExecutable"], "PDFium")
                self.assertEqual(info["CFBundlePackageType"], "FMWK")
                self.assertEqual(info["MinimumOSVersion"], "17.0")
                self.assertEqual(info["CFBundleSupportedPlatforms"], ["iPhoneSimulator" if simulator else "iPhoneOS"])

    def test_ios_framework_version_is_the_staged_release(self):
        with tempfile.TemporaryDirectory() as directory:
            path = pathlib.Path(directory) / "Info.plist"
            framework.write(path, False)
            info = plistlib.loads(path.read_bytes())
            build = stage.RELEASE.removeprefix("chromium/")
            self.assertEqual(info["CFBundleVersion"], build)
            self.assertEqual(info["CFBundleShortVersionString"], f"{build}.0.0")


if __name__ == "__main__":
    unittest.main()
