#!/usr/bin/env python3
"""Recompile bridge glue only using previously generated official Bazel actions.
Run build.sh for fresh/full builds. No generators or dependency builds run here.
"""
import os
import pathlib
import re
import shlex
import shutil
import subprocess

root = pathlib.Path(__file__).resolve().parents[2]
work = root / '.experiments/mozc'
src = work / 'mozc-c4ed4683fb400b240e81d0a3895d024e3e21325e/src'
execroot = (src / 'bazel-out').resolve().parent
shutil.copy2(root / 'native/mozc_bridge/candidate_bridge.cc', src / 'candidate_bridge/candidate_bridge.cc')
env = dict(os.environ, HOME=str(work / 'build-home'), XDG_CONFIG_HOME=str(work / 'build-home/.config'))
outputs = work / 'stdio-glue'
outputs.mkdir(exist_ok=True)
replacements = {}
for name in ['compile', 'link']:
    # Read-only aquery describes cached actions without executing generators.
    mnemonic = 'CppCompile' if name == 'compile' else 'CppLink'
    query = subprocess.run([str(work / 'bazel'), '--batch',
        '--host_jvm_args=-Djavax.net.ssl.trustStore=/etc/ssl/certs/java/cacerts',
        '--output_user_root=' + str(work / 'bazel-cache'), 'aquery',
        '--config=release_build', f'mnemonic("{mnemonic}", //candidate_bridge:mozc_candidate_bridge)',
        '--output=text'], cwd=src, capture_output=True, text=True, check=True)
    text = query.stdout
    (work / f'{name}-action.txt').write_text(text)
    commands = re.findall(r'Command Line: \(exec (.*?)\)\n# Configuration:', text, re.S)
    if not commands:
        raise SystemExit(f'Missing cached {name} action; run build.sh')
    for command in commands:
        argv = shlex.split(command.replace('\\\n', ''))
        if argv[0] != '/usr/bin/gcc':
            raise SystemExit('Unexpected compiler')
        if name == 'compile':
            for flag in ['-MF', '-o']:
                i = argv.index(flag) + 1
                replacements[argv[i]] = str(outputs / pathlib.Path(argv[i]).name)
                argv[i] = replacements[argv[i]]
        else:
            # Expand the official generated linker response file, replacing only
            # our glue object and destination. Leave cached dependency outputs read-only.
            expanded = []
            for arg in argv:
                if arg.startswith('@'):
                    expanded.extend(shlex.split((execroot / arg[1:]).read_text()))
                else:
                    expanded.append(arg)
            argv = [replacements.get(arg, arg) for arg in expanded]
            argv[argv.index('-o') + 1] = str(outputs / 'mozc_candidate_bridge')
        subprocess.run(argv, cwd=execroot, env=env, check=True)
shutil.copy2(outputs / 'mozc_candidate_bridge', work / 'bin/mozc_candidate_bridge')
print('Cached bridge compile/link completed; no generator actions executed.')
