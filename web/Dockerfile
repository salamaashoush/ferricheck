# syntax=docker/dockerfile:1.7
FROM oven/bun:1 AS build
WORKDIR /app
COPY package.json bun.lock ./
RUN bun install --frozen-lockfile
COPY . .
RUN bun run build

FROM oven/bun:1-slim
WORKDIR /app
COPY --from=build /app/.output ./.output
ENV PORT=3000 NODE_ENV=production
EXPOSE 3000
USER bun
CMD ["bun", ".output/server/index.mjs"]
