// API Client for ESA Backend
import type { WorkloadEntity, TokenStats, VitalsSnapshot } from '@/types';

export function getApiBaseUrl(): string {
  if (typeof window !== 'undefined') {
    const params = new URLSearchParams(window.location.search);
    const paramServer = params.get('server') || params.get('api');
    if (paramServer) {
      const clean = paramServer.replace(/\/$/, '');
      localStorage.setItem('esa_server_url', clean);
      return clean;
    }
    const saved = localStorage.getItem('esa_server_url');
    if (saved) {
      return saved.replace(/\/$/, '');
    }
  }
  return (import.meta.env.VITE_API_URL || '').replace(/\/$/, '');
}

export function setApiBaseUrl(url: string) {
  if (typeof window !== 'undefined') {
    const clean = url.trim().replace(/\/$/, '');
    localStorage.setItem('esa_server_url', clean);
    window.dispatchEvent(new CustomEvent('esa-server-changed', { detail: clean }));
  }
}

export function getApiKey(): string {
  if (typeof window !== 'undefined') {
    const saved = localStorage.getItem('esa_api_key');
    if (saved) {
      return saved;
    }

    // Default to test/sandbox development key if configured at build time (never live secrets)
    return (
      import.meta.env.VITE_ESA_TEST_API_KEY ||
      import.meta.env.VITE_ESA_SANDBOX_API_KEY ||
      ''
    ).trim();
  }
  return '';
}

export function setApiKey(key: string) {
  if (typeof window !== 'undefined') {
    const clean = key.trim();
    if (clean) {
      localStorage.setItem('esa_api_key', clean);
    } else {
      localStorage.removeItem('esa_api_key');
    }
    window.dispatchEvent(new CustomEvent('esa-key-changed', { detail: clean }));
  }
}

export interface PaymentConfirmationResponse {
  success: boolean;
  status: string;
  payment_state: string;
  transaction_id: string;
  provider: string;
  provider_order_id?: string;
  order_id?: string;
  payment_reference?: string;
  payment_id?: string;
  cf_payment_id?: string;
  mihpayid?: string;
  amount_minor: number;
  currency: string;
  idempotent: boolean;
  message: string;
  [key: string]: any;
}

export class ApiClient {
  private customBaseUrl?: string;

  constructor(customBaseUrl?: string) {
    this.customBaseUrl = customBaseUrl;
  }

  getBaseUrl(): string {
    return this.customBaseUrl || getApiBaseUrl();
  }

  private getHeaders(customHeaders: Record<string, string> = {}): Record<string, string> {
    const headers: Record<string, string> = {
      'Content-Type': 'application/json',
      ...customHeaders,
    };
    const key = getApiKey();
    if (key) {
      headers['Authorization'] = `Bearer ${key}`;
    }
    return headers;
  }

  async get<T>(path: string): Promise<T> {
    const response = await fetch(`${this.getBaseUrl()}${path}`, {
      headers: this.getHeaders(),
    });
    if (!response.ok) {
      throw new Error(`API error: ${response.statusText}`);
    }
    return response.json();
  }

  async post<T>(path: string, data?: any): Promise<T> {
    const response = await fetch(`${this.getBaseUrl()}${path}`, {
      method: 'POST',
      headers: this.getHeaders(),
      body: data !== undefined ? JSON.stringify(data) : undefined,
    });
    if (!response.ok) {
      throw new Error(`API error: ${response.statusText}`);
    }
    return response.json();
  }

  // Workload endpoints
  async getWorkloads(): Promise<WorkloadEntity[]> {
    return this.get<WorkloadEntity[]>('/api/workloads');
  }

  async getWorkload(id: string) {
    return this.get(`/api/workloads/${id}`);
  }

  async createWorkload(workload: any) {
    return this.post('/api/workloads', workload);
  }

  async getVitalsHistory(): Promise<{ snapshots: VitalsSnapshot[]; latest: VitalsSnapshot | null }> {
    return this.get<{ snapshots: VitalsSnapshot[]; latest: VitalsSnapshot | null }>(
      '/api/vitals/history'
    );
  }

  // Demo endpoints
  async triggerSpike(workloadId: string, multiplier: number) {
    return this.post('/api/demo/trigger-spike', { workload_id: workloadId, multiplier });
  }

  // Metrics endpoints
  async getTokenMetrics(): Promise<TokenStats> {
    return this.get<TokenStats>('/api/metrics/tokens');
  }

  // Agent endpoints
  async getAgentsStatus() {
    return this.get('/api/agents/status');
  }

  async getRecentActions() {
    return this.get('/api/actions/recent');
  }

  // Audit Trail endpoints
  async getAuditTrail() {
    return this.get('/api/audit/trail');
  }

  async getDecisionDetail(decisionId: string) {
    return this.get(`/api/audit/decision/${decisionId}`);
  }

  async replayDecision(decisionId: string) {
    return this.post(`/api/audit/replay/${decisionId}`, {});
  }

  // Effect Measurement endpoints
  async getEffectMeasurements() {
    return this.get('/api/effects/measurements');
  }

  async getRecentEffects() {
    return this.get('/api/effects/recent');
  }

  // AI Cost endpoints
  async getAICosts() {
    return this.get('/api/costs/ai');
  }

  async getCostsPerAgent() {
    return this.get('/api/costs/per-agent');
  }

  // Policy Verdict endpoints
  async getRecentVerdicts() {
    return this.get('/api/verdicts/recent');
  }

  async getVerdictStats() {
    return this.get('/api/verdicts/stats');
  }

  // Intent & Constraints endpoints
  async getActiveIntents() {
    return this.get('/api/intent/active');
  }

  async getConstraintViolations() {
    return this.get('/api/intent/violations');
  }

  // Demo scenario triggers
  async triggerScenario(scenario: string, intensity?: number) {
    return this.post(`/api/demo/scenario/${scenario}`, { intensity });
  }

  // Multi-Gateway Corridors
  async getGateways() {
    return this.get<any[]>('/api/gateways');
  }

  async toggleGateway(name: string) {
    return this.post<any>(`/api/gateways/${name}/toggle`);
  }

  async checkout(params: {
    amount: number;
    amount_minor?: number;
    currency?: string;
    gateway?: string;
    method?: string;
    payment_method?: string;
    customer_id?: string;
    customer_email?: string;
    customer_phone?: string;
    return_url?: string;
  }) {
    return this.post<any>('/api/payments/checkout', params);
  }

  async getCashfreeStatus() {
    return this.get<any>('/api/payments/cashfree/status');
  }

  async getPayUStatus() {
    return this.get<any>('/api/payments/payu/status');
  }

  async confirmCashfreePayment(orderId: string): Promise<PaymentConfirmationResponse> {
    return this.post<PaymentConfirmationResponse>('/api/payments/cashfree/confirm', { order_id: orderId });
  }

  async verifyPayUPayment(txnid: string): Promise<PaymentConfirmationResponse> {
    return this.post<PaymentConfirmationResponse>('/api/payments/payu/verify', { txnid });
  }

  async confirmRazorpayPayment(paymentId: string): Promise<PaymentConfirmationResponse> {
    return this.post<PaymentConfirmationResponse>('/api/razorpay/confirm', { payment_id: paymentId });
  }

  // Phase 3: Read-only Payment Intelligence & Persistent Memory
  async getPaymentIntelligenceSummary(limit = 50): Promise<any> {
    return this.get<any>(`/api/v1/intelligence/payments/summary?limit=${limit}`);
  }

  async investigatePayment(params: {
    transaction_id?: string;
    payment_reference?: string;
    question?: string;
  }): Promise<any> {
    return this.post<any>('/api/v1/intelligence/payments/investigate', params);
  }

  async getIntelligenceProvidersHealth(): Promise<any> {
    return this.get<any>('/api/v1/intelligence/payments/providers/health');
  }

  async getRecentPaymentMemory(memoryType?: string, limit = 20): Promise<any> {
    const qs = memoryType
      ? `?memory_type=${encodeURIComponent(memoryType)}&limit=${limit}`
      : `?limit=${limit}`;
    return this.get<any>(`/api/v1/intelligence/memory/recent${qs}`);
  }

  // Phase 5.2a: Persisted Benchmarks, Ablations & Safety Verification
  async getLatestBenchmark(): Promise<any> {
    return this.get<any>('/api/v1/benchmark/latest');
  }

  async getBenchmarkRuns(limit = 20, offset = 0, kind?: string): Promise<any> {
    const kindParam = kind ? `&kind=${encodeURIComponent(kind)}` : '';
    return this.get<any>(`/api/v1/benchmark/runs?limit=${limit}&offset=${offset}${kindParam}`);
  }

  async getBenchmarkRun(runId: string): Promise<any> {
    return this.get<any>(`/api/v1/benchmark/runs/${encodeURIComponent(runId)}`);
  }

  async runBenchmark(params: { scenario?: string; multiplier?: number; seed?: number } = {}): Promise<any> {
    return this.post<any>('/api/v1/benchmark/run', params);
  }

  async getBenchmarkAblations(): Promise<any> {
    return this.get<any>('/api/v1/benchmark/ablations');
  }

  async runBenchmarkAblations(): Promise<any> {
    return this.post<any>('/api/v1/benchmark/ablations', {});
  }

  async getLatestSafetyReport(): Promise<any> {
    return this.get<any>('/api/v1/safety/latest');
  }

  async runSafetyTests(): Promise<any> {
    return this.post<any>('/api/v1/safety/run', {});
  }
}

export const apiClient = new ApiClient();
