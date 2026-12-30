# MangoGreen Downloader — AMO source submission

This archive contains the complete source tree for version 0.5.0 of the Firefox extension submitted to AMO.

## Files in the submitted extension

The extension's own JavaScript, HTML, CSS, manifest and icon are included in their readable, original form. No first-party code minifier, bundler, transpiler or template engine is used.

The sidebar also loads `vendor/hls.light.min.js`, the unmodified, minified HLS.js 1.7.4 distribution. It is used by the sidebar to preview HLS streams. The original release, including the readable source and release build files, is available here:

- Exact included distribution file: https://github.com/video-dev/hls.js/blob/v1.7.4/dist/hls.light.min.js
- Readable HLS.js source for the same release: https://github.com/video-dev/hls.js/tree/v1.7.4/src
- HLS.js licence: https://github.com/video-dev/hls.js/blob/v1.7.4/LICENSE (Apache-2.0)

The copy in `vendor/hls.light.min.js` is included byte-for-byte as the upstream distribution file. It is not modified or rebuilt by this extension.

## Reproducing the submitted extension package

No build tools or dependency installation are required. Use the files in this archive as-is and create a ZIP with the extension files at the archive root, preserving the `vendor/` directory:

```sh
zip -r mangogreen-downloader-0.5.0.zip \
  manifest.json background.js media_matcher.js sidebar.html sidebar.css sidebar.js icon.svg \
  vendor/hls.light.min.js
```

The resulting extension package is the same set of files submitted to AMO. The separate `README.md` in this source archive is for the reviewer and is not part of the extension package.

## Notes for AMO reviewers

The only third-party runtime library is HLS.js 1.7.4, supplied unmodified as its upstream light minified distribution. Its exact published file, readable source, and licence are linked above. There are no private dependencies or generated first-party files.

## Runtime and data flow

The extension detects media requests in the current Firefox tabs. When the user chooses **MangoGreen으로 받기**, it sends the chosen media URL, page title and applicable request headers to the MeTube server configured in the extension settings. The local engine can receive headers such as cookies and authorization values needed for that user-selected download. **직접 받기** uses Firefox's downloads API. The extension does not send browsing or download data to an analytics service.
