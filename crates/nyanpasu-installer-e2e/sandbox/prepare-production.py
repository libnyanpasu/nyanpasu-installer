"""Copy read-only release assets and pack them; never execute a real product on the host."""
import argparse
import hashlib
import json
from pathlib import Path
import shutil
import subprocess

ROOT = Path(__file__).resolve().parents[3]

def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()

def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--assets', type=Path, required=True)
    parser.add_argument('--tauri', type=Path, required=True)
    parser.add_argument('--stub', type=Path, required=True)
    parser.add_argument('--bundler', type=Path, required=True)
    parser.add_argument('--vc-redist', type=Path, required=True)
    parser.add_argument('--vc-mode', choices=['embed', 'download'], default='embed')
    parser.add_argument('--out', type=Path, default=ROOT / 'target/e2e-sandbox/production/input')
    args = parser.parse_args()
    out = args.out.resolve()
    out.mkdir(parents=True, exist_ok=True)
    app = out / 'package/backend/tauri'
    app.mkdir(parents=True, exist_ok=True)
    extracted = args.assets / 'rc2-extract'
    original = json.loads(args.tauri.read_text(encoding='utf-8'))
    shutil.copy2(args.tauri, app / 'tauri.conf.json')
    (app / 'version.json').write_text(json.dumps({'version':'2.0.0-rc.2'}), encoding='utf-8')
    shutil.copy2(extracted / 'Clash Nyanpasu.exe', app / 'Clash Nyanpasu.exe')
    for binary in original['bundle']['externalBin']:
        target = app / (binary + '-x86_64-pc-windows-msvc.exe')
        target.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(extracted / (Path(binary).name + '.exe'), target)
    shutil.copytree(extracted / 'resources', app / 'resources', dirs_exist_ok=True)
    (app / 'icons').mkdir(exist_ok=True)
    shutil.copy2(args.tauri.parent / 'icons/icon.ico', app / 'icons/icon.ico')
    shutil.copy2(args.tauri.parent / '../../LICENSE', app / '../../LICENSE')
    shutil.copy2(Path(__file__).with_name('production-installer.toml'), app / 'installer.toml')
    shutil.copy2(args.assets / 'Clash.Nyanpasu_2.0.0-rc.1_x64-setup.exe', out / 'old-nsis.exe')
    shutil.copy2(args.vc_redist, out / 'baseline-vc-redist.exe')
    (out / 'SANDBOX-ONLY.txt').write_text('REAL RELEASED PRODUCT. NEVER EXECUTE ON HOST.\n', encoding='utf-8')
    expected = {p.relative_to(extracted).as_posix():digest(p) for p in extracted.rglob('*') if p.is_file() and not p.relative_to(extracted).parts[0].startswith('$') and p.name != 'uninstall.exe'}
    (out / 'expected-files.json').write_text(json.dumps(expected,indent=2),encoding='utf-8')
    inputs = {str(p.relative_to(args.assets)):digest(p) for p in args.assets.rglob('*') if p.is_file()}
    with (out / 'pack.log').open('w',encoding='utf-8') as log:
        subprocess.run([str(args.bundler.resolve()), 'pack', '--tauri-config', str(app / 'tauri.conf.json'), '-c', str(app / 'version.json'), '--installer-config', str(app / 'installer.toml'), '--target', 'x86_64-pc-windows-msvc', '--app-dir', str(app), '--stub', str(args.stub.resolve()), '--webview2', 'embed', '--webview2-bootstrapper', str(extracted / '$TEMP/MicrosoftEdgeWebview2Setup.exe'), '--vc-redist', ('embed=' + str(args.vc_redist.resolve())) if args.vc_mode == 'embed' else 'download', '--out', str(out / 'dist')], stdout=log, stderr=subprocess.STDOUT, check=True)
    assert 'VC++ requirement: 14.51.0.0 (x64)' in (out / 'pack.log').read_text(encoding='utf-8'), 'unexpected payload-derived runtime minimum'
    shutil.copy2(out / 'dist/Clash Nyanpasu_2.0.0-rc.2_x64-setup.exe', out / 'production-setup.exe')
    assert inputs == {str(p.relative_to(args.assets)):digest(p) for p in args.assets.rglob('*') if p.is_file()}, 'source assets changed'
    (out / 'inputs.json').write_text(json.dumps({'source_sha256':inputs,'tauri_sha256':digest(args.tauri),'vc_redist_sha256':digest(args.vc_redist),'vc_mode':args.vc_mode,'stub_sha256':digest(args.stub),'setup_sha256':digest(out / 'production-setup.exe')},indent=2),encoding='utf-8')

if __name__ == '__main__':
    main()
