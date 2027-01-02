import { describe, it, expect } from 'bun:test';
import {
  cn,
  formatLatency,
  formatThroughput,
  formatPercentage,
  formatRelativeTime,
  getWorkloadStateColor,
  getActionTypeLabel,
  interpolateValue,
} from '../lib/utils';

describe('formatLatency', () => {
  it('formats latency in milliseconds', () => {
    expect(formatLatency(123.456)).toBe('123ms');
    expect(formatLatency(50.1)).toBe('50ms');
    expect(formatLatency(0)).toBe('0ms');
  });
});

describe('formatThroughput', () => {
  it('formats small throughput', () => {
    expect(formatThroughput(500)).toBe('500/min');
  });

  it('formats large throughput in K', () => {
    expect(formatThroughput(1500)).toBe('1.5K/min');
    expect(formatThroughput(10000)).toBe('10.0K/min');
  });
});

describe('formatPercentage', () => {
  it('formats percentage values', () => {
    expect(formatPercentage(0.01)).toBe('1.00%');
    expect(formatPercentage(0.5)).toBe('50.00%');
    expect(formatPercentage(0.99)).toBe('99.00%');
  });
});

describe('getWorkloadStateColor', () => {
  it('returns correct color class for each state', () => {
    expect(getWorkloadStateColor('HEALTHY')).toBe('text-success');
    expect(getWorkloadStateColor('DEGRADED')).toBe('text-warning');
    expect(getWorkloadStateColor('OVERLOADED')).toBe('text-error');
    expect(getWorkloadStateColor('RECOVERING')).toBe('text-info');
  });

  it('returns default color for unknown state', () => {
    expect(getWorkloadStateColor('UNKNOWN')).toBe('text-text-secondary');
  });
});

describe('getActionTypeLabel', () => {
  it('returns human-readable labels', () => {
    expect(getActionTypeLabel('CREATE_REPLICA')).toBe('Create Replica');
    expect(getActionTypeLabel('SHIFT_ROUTE')).toBe('Shift Route');
    expect(getActionTypeLabel('ROLLBACK')).toBe('Rollback');
  });

  it('returns the action type for unknown types', () => {
    expect(getActionTypeLabel('UNKNOWN_ACTION')).toBe('UNKNOWN_ACTION');
  });
});

describe('formatting edge cases', () => {
  it('rounds latency to the nearest millisecond', () => {
    expect(formatLatency(0.4)).toBe('0ms');
    expect(formatLatency(99.6)).toBe('100ms');
  });

  it('switches throughput to K at exactly 1000', () => {
    expect(formatThroughput(999)).toBe('999/min');
    expect(formatThroughput(1000)).toBe('1.0K/min');
    expect(formatThroughput(0)).toBe('0/min');
  });

  it('formats percentage bounds', () => {
    expect(formatPercentage(0)).toBe('0.00%');
    expect(formatPercentage(1)).toBe('100.00%');
    expect(formatPercentage(0.12345)).toBe('12.35%');
  });

  it('describes relative time in the largest whole unit', () => {
    const ago = (ms: number) => new Date(Date.now() - ms).toISOString();
    expect(formatRelativeTime(ago(5_000))).toBe('5s ago');
    expect(formatRelativeTime(ago(5 * 60_000))).toBe('5m ago');
    expect(formatRelativeTime(ago(3 * 3_600_000))).toBe('3h ago');
    expect(formatRelativeTime(ago(2 * 86_400_000))).toBe('2d ago');
  });
});

describe('cn and interpolateValue', () => {
  it('merges classes and lets the later conflicting class win', () => {
    expect(cn('px-2', 'text-sm')).toBe('px-2 text-sm');
    expect(cn('px-2', 'px-4')).toBe('px-4');
    expect(cn('px-2', false, undefined)).toBe('px-2');
  });

  it('interpolates between values by progress', () => {
    expect(interpolateValue(10, 20, 0)).toBe(10);
    expect(interpolateValue(10, 20, 0.5)).toBe(15);
    expect(interpolateValue(10, 20, 1)).toBe(20);
  });
});
