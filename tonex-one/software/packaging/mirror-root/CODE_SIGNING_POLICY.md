# Code Signing Policy

This document describes the code signing and build provenance policy for **OpenRig for ToneX One** (`https://github.com/askitcommv-bit/openrig-tonex-one`).

## Code Signing & Certificate

Windows release executables are **not code-signed yet**. The project applied for a free open-source certificate from the **SignPath Foundation** (`https://signpath.org/`) and was not accepted for now (December 2026); it can apply again later.

- Windows SmartScreen or Smart App Control may warn about, or block, an unsigned file.
- The build workflow is ready to sign as soon as a certificate is available. This page will then name the publisher shown by Windows.

## Scope

Only official Windows release executables (`OpenRig-for-ToneX-One-v*.exe`) built from `https://github.com/askitcommv-bit/openrig-tonex-one` on GitHub-hosted `windows-latest` runners via `.github/workflows/windows.yml` on pushed `v*` tags are eligible for signing. Local developer builds, manual branch dispatches, forks, and third-party binaries are not covered by this policy.

## Build Provenance & Verification

Once `.github/workflows/windows.yml` and the updated `.github/workflows/macos.yml` are active in this repository, Windows (`.exe`) and macOS (`.dmg` / `.zip`) release builds produced by GitHub Actions carry cryptographic SLSA build provenance attestations generated via `actions/attest-build-provenance`. Historical pre-workflow releases do not carry GitHub build provenance attestations.

Users can verify provenance on workflow-built releases with the GitHub CLI:

```sh
gh attestation verify <file> --repo askitcommv-bit/openrig-tonex-one
```

Every release asset also includes a matching `.sha256` checksum file.

## Team Roles

- **Maintainer / Signing Approver:** `askitcommv-bit` (reviews changes, approves release tags, and approves signing requests).
- **Reviewers:** Repository maintainer and invited trusted reviewers who inspect pull requests and release diffs prior to tagging.
- **Contributors:** Submit source changes via pull requests; contributors do not have access to signing policies, API tokens, or release credentials.

## Privacy & Integrity

OpenRig is MIT-licensed open-source software with zero ads, zero analytics, and zero telemetry. The only network activity is an automatic startup check against the public GitHub Releases API for update notifications (no user data transmitted) and optional user-initiated TONE3000 community browser sign-in/downloads.
