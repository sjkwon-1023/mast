# Mast releases

When the user requests a release for a change, include the version bump in
the same pull request as the change. If the PR is already open, update its
branch before merging. A request to merge alone does not authorize a release.

1. Check the latest published release and remote tags. Use the requested
   version or the next patch version for a bug fix.
2. Set the same version in `apps/mast/src-tauri/Cargo.toml`,
   `apps/mast/src-tauri/tauri.conf.json` and the `mast-app` entry in
   `Cargo.lock`. Verify the final PR diff and wait for CI on that revision.
3. After the PR merges, push a new `vX.Y.Z` tag on the exact commit GitHub
   reports for the merge. Never move an existing release tag.
4. Follow the tag run in `.github/workflows/ci.yml`. Verify that the published
   GitHub Release contains the Windows app and hook for both x64 and ARM64
   plus the macOS ARM64 zip.
