## ADDED Requirements

### Requirement: Offline SBOM of the image
`scripts/base-catalog/build.sh` SHALL make `sbom.cdx.json` with `inflexa-pkg sbom --pkg-cache`, which reads the license of each PyPI wheel from its unpacked wheel in `pkg-cache/wheels/` and makes no network request. `sbom.cdx.json` SHALL be equal to the SBOM that `inflexa-pkg sbom --pkg-cache` makes with no network from the `base.lock` and the `pkg-cache/` of the image. The scenario of this requirement proves that the image alone gives its SBOM again. The online and offline license metadata of a wheel can be the same bytes, thus this scenario cannot show a network request. The tests of `inflexa-pkg sbom` prove that `--pkg-cache` makes no network request.

#### Scenario: The SBOM of the image is the offline SBOM of its pkg-cache
- **WHEN** `inflexa-pkg sbom --pkg-cache` runs with no network on the `base.lock` and the `pkg-cache/` of a built image, for the platform of the image and the `default` and `tools` environments
- **THEN** its output has the same bytes as `sbom.cdx.json` of the image
