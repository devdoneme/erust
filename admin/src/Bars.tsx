import { useState } from 'react';
import { theme } from 'antd';

interface Bar { key: string; label: string; value: number; note: string }

/** One series of bars from zero, with what a bar says on hover or focus. */
export function Bars({ data }: { data: Bar[] }) {
    const { token } = theme.useToken();
    const [at, setAt] = useState<number | null>(null);
    const top = Math.max(...data.map((d) => d.value), 1);
    const compact = new Intl.NumberFormat('vi-VN', { notation: 'compact', maximumFractionDigits: 1 });
    const every = Math.ceil(data.length / 10);
    const grid = { position: 'absolute', left: 0, right: 0, borderTop: `1px solid ${token.colorBorderSecondary}`, fontSize: 11, color: token.colorTextTertiary } as const;
    return (
        <div>
            <div style={{ height: 22, color: token.colorTextSecondary }}>{at !== null && `${data[at].label}: ${data[at].note}`}</div>
            <div style={{ position: 'relative', height: 200 }}>
                <div style={{ ...grid, top: 0 }}>{compact.format(top)}</div>
                <div style={{ ...grid, top: '50%' }}>{compact.format(top / 2)}</div>
                <div style={{ position: 'absolute', inset: '0 0 0 44px', display: 'flex', alignItems: 'flex-end', gap: 2, borderBottom: `1px solid ${token.colorBorder}` }}>
                    {data.map((d, i) => (
                        <div
                            key={d.key} tabIndex={0} role="img" aria-label={`${d.label}: ${d.note}`}
                            onMouseEnter={() => setAt(i)} onMouseLeave={() => setAt(null)} onFocus={() => setAt(i)} onBlur={() => setAt(null)}
                            style={{ flex: 1, height: '100%', display: 'flex', alignItems: 'flex-end', justifyContent: 'center' }}
                        >
                            <div style={{
                                width: '100%', maxWidth: 32, height: `${(d.value / top) * 100}%`, borderRadius: '4px 4px 0 0',
                                background: token.colorPrimary, opacity: at === null || at === i ? 1 : 0.55,
                            }} />
                        </div>
                    ))}
                </div>
            </div>
            <div style={{ display: 'flex', gap: 2, marginLeft: 44, fontSize: 11, color: token.colorTextTertiary }}>
                {data.map((d, i) => <div key={d.key} style={{ flex: 1, textAlign: 'center', whiteSpace: 'nowrap', minWidth: 0 }}>{i % every === 0 ? d.label : ''}</div>)}
            </div>
        </div>
    );
}
