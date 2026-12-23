# The try-out box: everything a tester needs, run with no network at all.
# Build:  docker build -t hermaion-try .claude/skills/hermaion-tester
FROM node:24-bookworm-slim
RUN apt-get update \
 && apt-get install -y --no-install-recommends curl ca-certificates python3 chromium procps xvfb \
 && rm -rf /var/lib/apt/lists/*
# Chromium's own sandbox needs user namespaces, which Docker's default profile refuses. The box
# is the sandbox here (no network, unprivileged user, read-only repo), so the browser runs with
# --no-sandbox, through a wrapper so that Hermaion's own "launch browser" works too.
# Never copy that flag to a browser outside this box.
RUN printf '#!/bin/sh\nexec /usr/bin/chromium --no-sandbox --disable-gpu --disable-dev-shm-usage "$@"\n' \
      > /usr/local/bin/chromium && chmod +x /usr/local/bin/chromium \
 && ln -s chromium /usr/local/bin/google-chrome
# The image's own unprivileged user (uid 1000): nothing in a session runs as root.
# A virtual screen (started by session.sh) for windows that are not headless.
ENV DISPLAY=:99
USER node
WORKDIR /work
