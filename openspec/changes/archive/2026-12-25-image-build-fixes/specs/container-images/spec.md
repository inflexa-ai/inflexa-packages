## ADDED Requirements

### Requirement: The provisioner has plain names of the archive tools
The `provisioner` image SHALL have `ar` and `ranlib` on `PATH` without a target prefix, because the build script of some packages calls them so. It SHALL have no other plain name of `binutils`, because a configure script of the catalog can find it.

#### Scenario: A build script calls ar
- **WHEN** CI makes a static library with `gcc`, `ar`, and `ranlib` in the `provisioner` image, and links a program with it
- **THEN** the program runs, and no other name in `/opt/build/<triplet>/bin` is on `PATH`

### Requirement: Each upload has a time limit
Each upload of a source bundle or of an image to `ghcr.io` SHALL run through `images/upload.sh`, which copies it from a registry with `docker buildx imagetools create`. It SHALL give each of three attempts a time limit of 300 seconds, wait 10 seconds between two attempts, and write the result of a failed attempt to the log. No upload to `ghcr.io` SHALL use `docker push`, because the daemon keeps a stalled upload after its client stops. The time limit of each job SHALL be longer than all attempts of its uploads.

#### Scenario: An upload stalls
- **WHEN** the registry stops to read the first upload of a layer, for a source bundle or for an image
- **THEN** the attempt stops at its limit, the log says so, and the second attempt makes the image public

#### Scenario: Each attempt fails
- **WHEN** three attempts of an upload fail
- **THEN** the command fails with the exit code of the last attempt, and nothing after it runs
