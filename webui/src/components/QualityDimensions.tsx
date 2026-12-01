import type { Review } from '../types';
import { scorePercent, scoreTone } from '../lib/utils';

type QualityDimensionKey = 'readability' | 'correctness_risk' | 'test_coverage' | 'security';

interface QualityDimensionSpec {
  key: QualityDimensionKey;
  weight: number;
  labels: {
    en: string;
    zh: string;
  };
}

const QUALITY_DIMENSION_SPECS: QualityDimensionSpec[] = [
  { key: 'readability', weight: 20, labels: { en: 'Readability', zh: '可读性' } },
  { key: 'correctness_risk', weight: 40, labels: { en: 'Correctness risk', zh: '正确性风险' } },
  { key: 'test_coverage', weight: 20, labels: { en: 'Test coverage', zh: '测试覆盖' } },
  { key: 'security', weight: 20, labels: { en: 'Security', zh: '安全' } },
];

type QualityLanguage = keyof QualityDimensionSpec['labels'];

function qualityLanguage(language: string): QualityLanguage {
  return language === 'en' ? 'en' : 'zh';
}

export function qualityDimensionLabel(label: string, language: string): string {
  const spec = QUALITY_DIMENSION_SPECS.find((item) => item.key === label || item.labels.en === label || item.labels.zh === label);
  return spec ? spec.labels[qualityLanguage(language)] : label;
}

export function qualityDimensionsTitle(language: string): string {
  const lang = qualityLanguage(language);
  const weights = QUALITY_DIMENSION_SPECS.map((spec) => `${spec.labels[lang]} ${spec.weight}%`).join(' · ');
  return lang === 'en' ? `Quality dimensions (${weights})` : `质量分项（${weights}）`;
}

interface QualityDimensionsProps {
  dimensions: Review['dimensions'];
  language: string;
}

export function QualityDimensions({ dimensions, language }: QualityDimensionsProps) {
  return (
    <section className="detail-section">
      <div className="section-heading"><h3>{qualityDimensionsTitle(language)}</h3></div>
      <div className="dimension-grid">
        {dimensions.map((dimension, index) => {
          const label = Array.isArray(dimension) ? dimension[0] : dimension.label;
          const value = Array.isArray(dimension) ? dimension[1] : dimension.score;
          const tone = scoreTone(value);
          return (
            <div className={`dimension dimension--${tone}`} key={`${label}-${index}`}>
              <span>{qualityDimensionLabel(label, language)}</span>
              <strong>{String(value)}</strong>
              <div><span style={{ width: `${scorePercent(value)}%` }} /></div>
            </div>
          );
        })}
      </div>
    </section>
  );
}
