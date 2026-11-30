# syntax=docker/dockerfile:1

# --- Stage 1: Build ---
#
# The major here is the app's Node, and it is the same major CI pins in
# .github/workflows/ci.yml. Move the two together: `NodePin.test.ts` fails the build when
# they disagree, so neither half can drift on its own. This was `node:20-alpine` until #98 —
# upstream EOL since 2026-04-30, and already deleted from the nixpkgs package set, so a
# local build could not reproduce the image at all.
#
# Bumping this is not a display change: the `dist/` produced by node:20-alpine and
# node:24-alpine was compared file-by-file (sha256) and was identical, and every currency
# string the app prints is identical across Node 20, 24 and 26. See
# frontend/src/utils/formatters.ts for why the money surface stopped being engine-dependent.
FROM node:24-alpine AS builder

WORKDIR /build

# Copy dependency files first for layer caching
COPY package.json package-lock.json ./

RUN npm ci

# Copy source and build
COPY . .
RUN npm run build

# --- Stage 2: Serve with nginx ---
FROM nginx:1.27-alpine AS runtime

# Remove default nginx site and config
RUN rm -rf /usr/share/nginx/html/* /etc/nginx/conf.d/default.conf

# Copy built frontend assets from builder stage
COPY --from=builder /build/dist /usr/share/nginx/html

# Copy custom nginx config (proxies /api and /api-docs to the backend sidecar)
COPY nginx.conf /etc/nginx/conf.d/default.conf

EXPOSE 80

ENTRYPOINT ["nginx", "-g", "daemon off;"]
