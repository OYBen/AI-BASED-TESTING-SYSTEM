FROM node:22.23.5-bookworm-slim
WORKDIR /app
ENV NODE_ENV=production
COPY adapters/dingtalk/package.json adapters/dingtalk/package-lock.json ./
RUN npm ci --omit=dev --ignore-scripts --no-audit --no-fund && npm cache clean --force
COPY adapters/dingtalk/intake.mjs adapters/dingtalk/stream.mjs ./
USER node
ENTRYPOINT ["node", "stream.mjs"]
