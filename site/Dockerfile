# syntax=docker/dockerfile:1.7
FROM oven/bun:1 AS build
WORKDIR /app
ARG VITE_APP_URL=https://app.ferricheck.com
ARG VITE_DOCS_URL=https://app.ferricheck.com/docs
ARG VITE_SITE_URL=https://ferricheck.com
ENV VITE_APP_URL=$VITE_APP_URL \
    VITE_DOCS_URL=$VITE_DOCS_URL \
    VITE_SITE_URL=$VITE_SITE_URL
COPY package.json bun.lock ./
RUN bun install --frozen-lockfile
COPY . .
RUN bun run build

FROM caddy:2-alpine
COPY Caddyfile /etc/caddy/Caddyfile
COPY --from=build /app/dist /srv
EXPOSE 8080
CMD ["caddy", "run", "--config", "/etc/caddy/Caddyfile", "--adapter", "caddyfile"]
