/** @type {import('next').NextConfig} */
const BACKEND = process.env.BACKEND_URL || 'http://cicd-control-plane.cicd-platform.svc.cluster.local';

const nextConfig = {
  reactStrictMode: true,
  output: 'standalone',
  experimental: {
    proxyTimeout: 300_000,
  },
  async rewrites() {
    return [
      { source: '/auth/:path*', destination: `${BACKEND}/auth/:path*` },
      { source: '/api/v2/:path*', destination: `${BACKEND}/api/v2/:path*` },
      { source: '/api/v3/:path*', destination: `${BACKEND}/api/v3/:path*` },
      { source: '/previews/:path*', destination: `${BACKEND}/previews/:path*` },
      { source: '/webhooks/:path*', destination: `${BACKEND}/webhooks/:path*` },
      { source: '/health', destination: `${BACKEND}/health` },
      { source: '/health/:path*', destination: `${BACKEND}/health/:path*` },
    ];
  },
};

module.exports = nextConfig;
