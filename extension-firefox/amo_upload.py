#!/usr/bin/env python3
"""Upload and sign the Firefox extension via Mozilla AMO v5 API."""

import base64
import hashlib
import hmac
import json
import os
import sys
import time
import urllib.error
import urllib.request
import uuid

REPO_ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
EXT_DIR = os.path.dirname(os.path.abspath(__file__))
AMO_BASE = 'https://addons.mozilla.org/api/v5'


def load_dotenv(path):
    if not os.path.exists(path):
        return
    with open(path, 'r', encoding='utf-8') as f:
        for raw in f:
            line = raw.strip()
            if not line or line.startswith('#') or '=' not in line:
                continue
            k, v = line.split('=', 1)
            k = k.strip()
            v = v.strip().strip('"').strip("'")
            os.environ.setdefault(k, v)


def b64url(data: bytes) -> str:
    return base64.urlsafe_b64encode(data).rstrip(b'=').decode('ascii')


def make_jwt(issuer: str, secret: str) -> str:
    now = int(time.time())
    header = b64url(json.dumps({'alg': 'HS256', 'typ': 'JWT'}, separators=(',', ':')).encode())
    payload = b64url(json.dumps({
        'iss': issuer,
        'jti': str(uuid.uuid4()),
        'iat': now,
        'exp': now + 180,
    }, separators=(',', ':')).encode())
    signing_input = f'{header}.{payload}'.encode('ascii')
    sig = hmac.new(secret.encode('utf-8'), signing_input, hashlib.sha256).digest()
    return f'{header}.{payload}.{b64url(sig)}'


def api_json(method: str, url: str, issuer: str, secret: str, body=None, content_type='application/json'):
    headers = {'Authorization': f'JWT {make_jwt(issuer, secret)}'}
    data = None
    if body is not None:
        if isinstance(body, bytes):
            data = body
        else:
            data = json.dumps(body).encode('utf-8')
        headers['Content-Type'] = content_type
    req = urllib.request.Request(url, data=data, headers=headers, method=method)
    try:
        with urllib.request.urlopen(req, timeout=60) as resp:
            raw = resp.read().decode('utf-8')
            return resp.status, json.loads(raw) if raw else {}
    except urllib.error.HTTPError as e:
        raw = e.read().decode('utf-8', errors='replace')
        try:
            return e.code, json.loads(raw)
        except Exception:
            return e.code, {'raw': raw}


def encode_multipart(fields: dict, files: dict):
    boundary = f'----amoBoundary{uuid.uuid4().hex}'
    chunks = []
    for name, val in fields.items():
        chunks.append(f'--{boundary}\r\n'.encode())
        chunks.append(f'Content-Disposition: form-data; name="{name}"\r\n\r\n'.encode())
        chunks.append(f'{val}\r\n'.encode())
    for name, (filename, data, mime) in files.items():
        chunks.append(f'--{boundary}\r\n'.encode())
        chunks.append(
            f'Content-Disposition: form-data; name="{name}"; filename="{filename}"\r\n'.encode()
        )
        chunks.append(f'Content-Type: {mime}\r\n\r\n'.encode())
        chunks.append(data)
        chunks.append(b'\r\n')
    chunks.append(f'--{boundary}--\r\n'.encode())
    return b''.join(chunks), f'multipart/form-data; boundary={boundary}'


def main():
    load_dotenv(os.path.join(REPO_ROOT, '.env'))
    load_dotenv(os.path.join(EXT_DIR, '.env'))

    issuer = os.environ.get('FIREFOX_JWT_ISSUER') or os.environ.get('AMO_JWT_ISSUER')
    secret = os.environ.get('FIREFOX_JWT_SECRET') or os.environ.get('AMO_JWT_SECRET')
    if not issuer or not secret:
        print('Error: FIREFOX_JWT_ISSUER / FIREFOX_JWT_SECRET not found in .env', file=sys.stderr)
        sys.exit(1)

    with open(os.path.join(EXT_DIR, 'manifest.json'), 'r', encoding='utf-8') as f:
        manifest = json.load(f)
    version = manifest['version']
    addon_id = manifest['browser_specific_settings']['gecko']['id']

    zip_path = os.path.join(EXT_DIR, f'metube-media-sniffer-{version}.zip')
    src_zip_path = os.path.join(EXT_DIR, f'metube-media-sniffer-{version}-source.zip')
    if not os.path.exists(zip_path):
        print(f'Error: {zip_path} not found', file=sys.stderr)
        sys.exit(1)

    # Check existing addon channel
    channel = 'unlisted'
    st, addon_info = api_json('GET', f'{AMO_BASE}/addons/addon/{addon_id}/', issuer, secret)
    print(f'Addon lookup ({addon_id}): HTTP {st}')
    if st == 200:
        cur_ver = (addon_info.get('current_version') or {}).get('version')
        if addon_info.get('status') in ('public', 'nominated'):
            channel = 'listed'
        print(f'  status={addon_info.get("status")}, current_version={cur_ver}, channel={channel}')

    # 1. Upload XPI/ZIP
    with open(zip_path, 'rb') as f:
        zip_bytes = f.read()
    body, ctype = encode_multipart(
        {'channel': channel},
        {'upload': (os.path.basename(zip_path), zip_bytes, 'application/zip')},
    )
    st, upload_res = api_json('POST', f'{AMO_BASE}/addons/upload/', issuer, secret, body=body, content_type=ctype)
    print(f'Upload POST: HTTP {st}')
    if st not in (200, 201, 202):
        print(json.dumps(upload_res, ensure_ascii=False, indent=2))
        sys.exit(1)

    upload_uuid = upload_res['uuid']
    print(f'  upload uuid={upload_uuid}')

    # 2. Poll validation
    for _ in range(40):
        st, val_res = api_json('GET', f'{AMO_BASE}/addons/upload/{upload_uuid}/', issuer, secret)
        if val_res.get('processed'):
            print(f'Validation processed: valid={val_res.get("valid")}')
            if not val_res.get('valid'):
                print(json.dumps(val_res.get('validation'), ensure_ascii=False, indent=2))
                sys.exit(1)
            break
        time.sleep(2)
    else:
        print('Validation timed out')
        sys.exit(1)

    # 3. Create version (with source zip if present)
    files = {}
    if os.path.exists(src_zip_path):
        with open(src_zip_path, 'rb') as f:
            files['source'] = (os.path.basename(src_zip_path), f.read(), 'application/zip')
    if files:
        v_body, v_ctype = encode_multipart({'upload': upload_uuid}, files)
        st, ver_res = api_json(
            'POST',
            f'{AMO_BASE}/addons/addon/{addon_id}/versions/',
            issuer,
            secret,
            body=v_body,
            content_type=v_ctype,
        )
    else:
        st, ver_res = api_json(
            'POST',
            f'{AMO_BASE}/addons/addon/{addon_id}/versions/',
            issuer,
            secret,
            body={'upload': upload_uuid},
        )
    print(f'Create version ({version}): HTTP {st}')
    if st not in (200, 201, 202):
        print(json.dumps(ver_res, ensure_ascii=False, indent=2))
        sys.exit(1)

    ver_id = ver_res['id']
    print(f'  version id={ver_id}, file status={(ver_res.get("file") or {}).get("status")}')

    # 4. Poll for signed file URL
    file_url = None
    for _ in range(30):
        st, v_info = api_json('GET', f'{AMO_BASE}/addons/addon/{addon_id}/versions/{ver_id}/', issuer, secret)
        file_obj = v_info.get('file') or {}
        f_status = file_obj.get('status')
        if f_status == 'public' and file_obj.get('url'):
            file_url = file_obj['url']
            break
        if f_status == 'disabled':
            print('Version disabled/rejected by AMO:', json.dumps(v_info, ensure_ascii=False, indent=2))
            sys.exit(1)
        time.sleep(2)

    if file_url:
        out_xpi = os.path.join(EXT_DIR, f'metube-media-sniffer-{version}.xpi')
        req = urllib.request.Request(file_url, headers={'Authorization': f'JWT {make_jwt(issuer, secret)}'})
        with urllib.request.urlopen(req, timeout=60) as resp, open(out_xpi, 'wb') as out:
            out.write(resp.read())
        print(f'Signed XPI downloaded: {out_xpi}')
    else:
        print('Version submitted! Status is still pending review (manual review or delayed signing).')


if __name__ == '__main__':
    main()
