#!/usr/bin/env python3
"""Run the same credential and DAC test ELF on FocOS and RISC-V Linux."""
import argparse
import hashlib
import json
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile

from mountns_diff_smoke import pack_cpio_tree
from process_smoke import build_user
from sched_diff_smoke import linux_release
from smoke import ELF, EVIDENCE_DIR, ROOT, validate_result
from syslog_diff_smoke import capture, differences, qemu

PROCESS_CASES = {
    "setgroups_unpriv_eperm_precedence": -1,
    "setgroups_root_validation_and_sort": 0,
    "getgroups_validation_and_dups": 4,
    "proc_status_empty_and_populated_creds": 0,
    "memfd_create_unpriv_owner_and_dac": 0,
    "exec_suid_updates_euid_suid_preserves_ruid_groups": 0,
    "exec_sgid_with_ixgrp_updates_egid_sgid": 0,
    "exec_sgid_without_ixgrp_ignored": 0,
    "exec_no_new_privs_blocks_suid_sgid": 0,
    "exec_ms_nosuid_bind_blocks_suid_source_allows": 0,
    "exec_suid_shebang_script_does_not_elevate": 0,
    "exec_pt_interp_suid_does_not_elevate": 0,
    "exec_failure_preserves_creds_and_dumpable": 0,
    "dumpable_reset_on_normal_readable_exec": 0,
    "dumpable_zero_when_euid_ne_ruid_on_normal_exec": 0,
    "dumpable_xonly_elf_user_zero_root_one": 0,
    "setresuid_euid_change_clears_dumpable": 0,
    "proc_pid_exe_enforces_dumpable": 0,
}
FILESYSTEM_CASES = {
    "dac_owner_triad_overrides_group_and_other": -13,
    "dac_supplementary_group_rwx_access": 0,
    "dac_intermediate_dir_missing_search_eacces": -13,
    "dac_root_traverses_000_dir_but_exec_0644_eacces": -13,
    "dac_chdir_xonly_0111_ok_open_rdonly_eacces": 0,
    "dac_creat_existing_file_in_0555_dir_ok": 0,
    "sticky_unlink_rmdir_rename_src_dst_eperm": -1,
    "sgid_dir_mkdir_and_creat_group_inheritance_and_strip": 0,
    "protected_regular_other_file_o_creat_eacces": -13,
    "protected_regular_own_file_o_creat_ok": 0,
    "protected_regular_dirowned_file_o_creat_ok": 0,
    "protected_regular_without_o_creat_uses_dac": 0,
    "protected_regular_non_sticky_0777_ok": 0,
    "protected_regular_group_sticky_1775_ok": 0,
    "protected_regular_root_does_not_bypass_eacces": -13,
    "protected_regular_creat_excl_eexist_precedence": -17,
    "utimensat_dac_now_vs_explicit": 0,
    "chown_supp_group_ok_nonsupp_eperm": 0,
    "chmod_supp_group_preserves_sgid_nonsupp_strips": 0,
    "chown_clears_suid_and_conditional_sgid": 0o0755,
    "write_and_truncate_clear_suid_sgid_for_nonroot_only": 0,
    "write_and_truncate_clear_sgid_for_nonmember_without_ixgrp": 0,
    "zero_length_write_preserves_suid_sgid": 0,
}
EXPECTED = {
    **PROCESS_CASES,
    **FILESYSTEM_CASES,
    **{f"{name}_ext4": value for name, value in FILESYSTEM_CASES.items()},
}
DONE = "CREDS_DAC_DIFF_DONE"
CASE = re.compile(r"CASE ([a-z0-9_]+) = (0|-?[1-9][0-9]*)")


def parse_cases(output, expected=EXPECTED):
    cases = {}
    order = iter(expected)
    done = False
    for line in output.splitlines():
        if line == "CREDS_DAC_DIFF_FAILED":
            raise ValueError("guest assertion failed")
        if line == DONE:
            if done:
                raise ValueError(f"duplicate {DONE}")
            done = True
        elif line.startswith("CASE "):
            match = CASE.fullmatch(line)
            if not match:
                raise ValueError(f"malformed case: {line!r}")
            name, value = match.groups()
            if done or name in cases:
                raise ValueError(f"late or duplicate case: {name}")
            next_name = next(order, None)
            if name != next_name:
                raise ValueError(f"expected case {next_name!r}, got {name!r}")
            cases[name] = int(value)
    if not done:
        raise ValueError(f"missing {DONE}")
    if (missing := next(order, None)) is not None:
        raise ValueError(f"missing case: {missing}")
    return cases


def ext4_image(path, *options):
    subprocess.run(
        ["mke2fs", "-q", "-F", "-t", "ext4", *options, str(path), "16M"],
        check=True,
    )


def drive(path, name, read_only=False):
    readonly = "on" if read_only else "off"
    return [
        "-drive", f"file={path},format=raw,if=none,id={name},readonly={readonly}",
        "-device", f"virtio-blk-device,drive={name}",
    ]


# Older reference bundles kept the matching modules in a separate worktree.
REFERENCE_MODULES = (
    "virtio_ring", "virtio", "virtio_mmio", "virtio_blk",
    "crc16", "mbcache", "jbd2", "ext4",
)


def stage_linux_modules(root, kernel, modules):
    candidates = [modules] if modules else [
        kernel.parent / "modules",
        *sorted(ROOT.glob("devdoc/worktree-cleanup-*/Focos-*/target/test001/current/modules")),
    ]
    for directory in candidates:
        paths = [directory / f"{name}.ko" for name in REFERENCE_MODULES]
        if all(path.is_file() for path in paths):
            destination = root / "modules"
            destination.mkdir()
            hashes = {}
            for path in paths:
                data = path.read_bytes()
                hashes[path.name] = hashlib.sha256(data).hexdigest()
                shutil.copyfile(path, destination / path.name)
            return hashes
    if modules:
        raise ValueError(f"incomplete reference kernel modules in {modules}")
    return {}


def run(args):
    args.out.mkdir(parents=True, exist_ok=True)
    evidence = args.out / "result.json"
    report = {
        "result": "FAIL",
        "contract_cases": len(EXPECTED),
        "filesystems": ["tmpfs", "ext4"],
        "data_modification_credentials": "Non-root file owner with and without membership in the file's group, plus root.",
        "reference_linux_sysctls": {"fs.protected_regular": 1, "fs.suid_dumpable": 0},
        "vfat_differential_boundary": (
            "Reference Linux 6.18.63-0-lts lacks CONFIG_VFAT_FS (mount returns ENODEV). "
            "vfat fixed-owner behavior is covered by FocOS Rust unit tests and "
            "the /dev/vda2 checks in the QEMU process_smoke.py suite."
        ),
        "runs": {},
    }
    try:
        if not ELF.is_file():
            raise ValueError("FocOS ELF missing; run make build")
        if args.linux_kernel and not args.linux_kernel.is_file():
            raise ValueError(f"Linux Image missing: {args.linux_kernel}")
        report["qemu"] = subprocess.check_output(
            ["qemu-system-riscv64", "--version"], text=True
        ).splitlines()[0]
        with tempfile.TemporaryDirectory(prefix="focos-creds-dac-") as temp:
            work = Path(temp)
            root = work / "root"
            for name in ("dev", "proc", "tmp_work", "ext4_work"):
                (root / name).mkdir(parents=True)
            init = root / "init"
            build_user(
                "creds_dac_diff.rs", init, "-Crelocation-model=static",
                "-Clink-arg=-Ttext=0x20000",
            )
            init.chmod(0o755)
            report["init_sha256"] = hashlib.sha256(init.read_bytes()).hexdigest()

            root_disk = work / "root.ext4"
            scratch = work / "scratch.ext4"
            ext4_image(root_disk, "-d", str(root))
            ext4_image(scratch)
            kernels = {
                "focos": (
                    ELF, qemu(
                        ELF, "-append", "root=/dev/vda init=/init",
                        # QEMU virt assigns the first device the higher MMIO address.
                        # FocOS enumerates in ascending address order.
                        *drive(scratch, "scratch"), *drive(root_disk, "root", read_only=True),
                    ),
                ),
            }
            if args.linux_kernel:
                initrd = work / "initramfs.cpio"
                report["reference_linux_module_sha256"] = stage_linux_modules(
                    root, args.linux_kernel, args.linux_modules,
                )
                pack_cpio_tree(root, initrd)
                linux_scratch = work / "scratch.ext4_linux"
                ext4_image(linux_scratch)
                kernels["linux"] = (
                    args.linux_kernel, qemu(
                        args.linux_kernel, "-initrd", str(initrd), "-append",
                        "console=ttyS0 rdinit=/init quiet panic=-1", *drive(linux_scratch, "scratch"),
                    ),
                )

            failed = False
            for name, (kernel, command) in kernels.items():
                log = args.out / f"{name}.log"
                record = report["runs"][name] = {
                    "kernel_sha256": hashlib.sha256(kernel.read_bytes()).hexdigest(),
                    "command": command,
                    "serial_log": log.name,
                }
                try:
                    output, code = capture(command, log)
                    record["qemu_exit"] = code
                    if name == "focos":
                        validate_result(output, code)
                    elif code != 0:
                        raise ValueError(f"Linux QEMU exited with status {code}")
                    cases = record["cases"] = parse_cases(output)
                    if name == "focos":
                        if output.splitlines().count("FocOS init exit=0") != 1:
                            raise ValueError("expected one successful FocOS init exit")
                    else:
                        report["linux_kernel_release"] = linux_release(output)
                    record["differences_from_expected"] = differences(EXPECTED, cases)
                    failed |= bool(record["differences_from_expected"])
                except ValueError as error:
                    record["error"] = str(error)
                    failed = True

            focos = report["runs"]["focos"].get("cases")
            linux = report["runs"].get("linux", {}).get("cases")
            if focos is not None and linux is not None:
                report["differences_linux_vs_focos"] = differences(linux, focos)
                failed |= bool(report["differences_linux_vs_focos"])
            if failed:
                raise ValueError("credential or DAC contract failed")
            report["result"] = "PASS"
    except (ValueError, OSError, subprocess.CalledProcessError) as error:
        report["error"] = str(error)
        print(f"FAIL: {error}; see {evidence}", file=sys.stderr)
        return 1
    finally:
        evidence.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")

    scope = "FocOS vs Linux, 0 differences" if args.linux_kernel else "FocOS only"
    count = len(EXPECTED)
    print(f"PASS: creds/DAC {count}/{count} cases ({scope}); evidence: {evidence}")
    return 0


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--linux-kernel", type=Path, metavar="Image")
    parser.add_argument("--linux-modules", type=Path, metavar="DIR",
                        help="directory with matching uncompressed reference kernel modules")
    parser.add_argument("--out", type=Path, default=EVIDENCE_DIR / "creds-dac-diff")
    return run(parser.parse_args())


if __name__ == "__main__":
    sys.exit(main())
