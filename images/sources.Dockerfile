# The source bundles of the images. The context is the directory that
# `images/source-bundle.sh make` writes.
FROM scratch AS runtime
LABEL org.opencontainers.image.source=https://github.com/inflexa-ai/inflexa-packages \
      org.opencontainers.image.description="Source code of an Inflexa image, in /sources"
ADD debian.tar /

FROM runtime AS provisioner
ADD conda.tar /
