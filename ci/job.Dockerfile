# The CI image with this checkout on top, for `just ci` (ci/compose.yml builds it per run and removes it afterwards). What the build context
# holds is .dockerignore's.
ARG TAG
FROM localhost/jidoka-ci:${TAG}
# Names every layer built from here on, so the run can remove all of them, a failed build's included.
ARG RUN
LABEL jidoka.ci.run=${RUN}
COPY . /work
# No cached Cargo output travels with the checkout: the job builds it from source.
RUN bad="$(find /work -name target -type d -prune; ls -d /work/.git /work/tmp 2>/dev/null)"; \
    [ -z "$bad" ] || { echo "the build context holds what .dockerignore leaves out:" >&2; echo "$bad" >&2; exit 1; }
