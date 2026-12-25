import { useEffect, useRef, useState, type ReactNode } from 'react';
import { PageContainer } from '@ant-design/pro-components';
import { Alert, App, Button, Card, Collapse, ColorPicker, Dropdown, Flex, Input, InputNumber, Popconfirm, Segmented, Select, Space, Spin, Switch, Tag } from 'antd';
import { ArrowDownOutlined, ArrowUpOutlined, DeleteOutlined, PlusOutlined } from '@ant-design/icons';
import { useNavigate, useParams } from 'react-router-dom';
import { del, get, message as text, post, put } from '../api';
import { categoryOptions } from '../categories';

type Values = Record<string, unknown>;
interface Field {
    id: string; type: string; label?: string; default?: unknown; min?: number; max?: number;
    options?: { value: string; label: string }[]; fields?: Field[];
}
interface Section { key?: number; type: string; enabled: boolean; settings: Values }
interface Chosen { settings: Values; pages: Record<string, Section[]> }
interface Described {
    theme: { title: string; settings: { label: string; fields: Field[] }[]; pages: Record<string, { label: string }> };
    sections: Record<string, { label: string; settings?: Field[] }>;
    active: boolean; has_draft: boolean; values: Chosen;
}
interface Choice { value: number; label: string }

let nextKey = 1;
const keyed = (values: Chosen): Chosen => ({
    ...values,
    pages: Object.fromEntries(Object.entries(values.pages).map(([page, list]) => [page, list.map((s) => ({ ...s, key: nextKey++ }))])),
});

const WRONG: [string, string][] = [
    ['an address starting with / or https:// is needed.', 'cần địa chỉ bắt đầu bằng / hoặc https://'],
    ['the number is out of range.', 'số nằm ngoài khoảng cho phép'],
    ['a colour like #1a2b3c is needed.', 'cần mã màu dạng #1a2b3c'],
];
const explained = (error: unknown) => WRONG.reduce((all, [from, to]) => all.replace(from, to), text(error));

function moved<T>(list: T[], from: number, by: number): T[] {
    const next = [...list];
    const [item] = next.splice(from, 1);
    next.splice(from + by, 0, item);
    return next;
}

function OrderButtons({ index, count, onMove, onRemove }: { index: number; count: number; onMove: (by: number) => void; onRemove: () => void }) {
    return (
        <Space size={0}>
            <Button type="text" size="small" icon={<ArrowUpOutlined />} aria-label="Lên" disabled={index === 0} onClick={() => onMove(-1)} />
            <Button type="text" size="small" icon={<ArrowDownOutlined />} aria-label="Xuống" disabled={index === count - 1} onClick={() => onMove(1)} />
            <Button type="text" size="small" danger icon={<DeleteOutlined />} aria-label="Xóa" onClick={onRemove} />
        </Space>
    );
}

function Control({ field, value, onChange, categories }: { field: Field; value: unknown; onChange: (v: unknown) => void; categories: Choice[] }) {
    const wide = { width: '100%' };
    const label = field.label ?? field.id;
    switch (field.type) {
        case 'color':
            return <ColorPicker value={value as string} disabledAlpha showText format="hex" onChangeComplete={(c) => onChange(c.toHexString().slice(0, 7))} />;
        case 'checkbox':
            return <Switch checked={value as boolean} onChange={onChange} aria-label={label} />;
        case 'number':
            return <InputNumber value={value as number} min={field.min} max={field.max} precision={0} onChange={(v) => v !== null && onChange(v)} style={wide} aria-label={label} />;
        case 'select':
            return <Select value={value as string} options={field.options} onChange={onChange} style={wide} aria-label={label} />;
        case 'category': {
            const options = [{ value: 0, label: 'Tất cả sản phẩm' }, ...categories];
            return <Select value={value as number} options={options} onChange={onChange} style={wide} showSearch={{ optionFilterProp: 'label' }} aria-label={label} />;
        }
        case 'textarea':
            return <Input.TextArea value={value as string} autoSize={{ minRows: 2, maxRows: 8 }} onChange={(e) => onChange(e.target.value)} aria-label={label} />;
        case 'list': {
            const items = (value as Values[] | undefined) ?? [];
            return (
                <Flex vertical gap={8}>
                    {items.map((item, i) => (
                        <Card key={i} size="small" title={`Mục ${i + 1}`} extra={(
                            <OrderButtons index={i} count={items.length} onMove={(by) => onChange(moved(items, i, by))} onRemove={() => onChange(items.filter((_, n) => n !== i))} />
                        )}>
                            <Fields fields={field.fields ?? []} values={item} categories={categories} onChange={(v) => onChange(items.map((old, n) => (n === i ? v : old)))} />
                        </Card>
                    ))}
                    <Button size="small" icon={<PlusOutlined />} disabled={items.length >= 30} onClick={() => onChange([...items, {}])}>Thêm mục</Button>
                </Flex>
            );
        }
        default:
            return <Input value={value as string} onChange={(e) => onChange(e.target.value)} placeholder={['url', 'image'].includes(field.type) ? '/… hoặc https://…' : undefined} aria-label={label} />;
    }
}

function Fields({ fields, values, onChange, categories }: { fields: Field[]; values: Values; onChange: (v: Values) => void; categories: Choice[] }) {
    if (fields.length === 0) return <>Phần này không có gì để chỉnh.</>;
    return (
        <Flex vertical gap={12}>
            {fields.map((f) => (
                <div key={f.id}>
                    <div style={{ marginBottom: 4 }}>{f.label ?? f.id}</div>
                    <Control field={f} value={values[f.id]} categories={categories} onChange={(v) => onChange({ ...values, [f.id]: v })} />
                </div>
            ))}
        </Flex>
    );
}

export default function Theme() {
    const { name = '' } = useParams();
    const { message } = App.useApp();
    const navigate = useNavigate();
    const [about, setAbout] = useState<Described>();
    const [values, setValues] = useState<Chosen>();
    const [categories, setCategories] = useState<Choice[]>([]);
    const [error, setError] = useState('');
    const [wrong, setWrong] = useState('');
    const [saving, setSaving] = useState(false);
    const [busy, setBusy] = useState(false);
    const [width, setWidth] = useState<'full' | 'phone'>('full');
    const frame = useRef<HTMLIFrameElement>(null);
    // What is not saved yet, and the save under way: one at a time, newest last.
    const waiting = useRef<Chosen | null>(null);
    const timer = useRef<number>(undefined);
    const running = useRef<Promise<boolean>>(Promise.resolve(true));

    useEffect(() => {
        get<Described>(`v1/admin/themes/${name}`).then((found) => {
            setAbout(found);
            setValues(keyed(found.values));
        }, (e) => setError(text(e)));
        // Without the right to see categories the list only has "all".
        categoryOptions().then(setCategories, () => undefined);
        return () => {
            window.clearTimeout(timer.current);
            // What was typed last is kept, and the shop is back to normal.
            void flush().then(() => fetch('/admin/preview'));
        };
    }, []);

    const refresh = () => frame.current?.contentWindow?.location.reload();

    /** Saves what is waiting; false when the server refused it. */
    function flush(): Promise<boolean> {
        window.clearTimeout(timer.current);
        running.current = running.current.then(async (before) => {
            const next = waiting.current;
            if (!next) return before;
            waiting.current = null;
            setSaving(true);
            try {
                await put(`v1/admin/themes/${name}/draft`, next);
                setWrong('');
                setAbout((a) => a && { ...a, has_draft: true });
                refresh();
                return true;
            } catch (e) {
                setWrong(explained(e));
                return false;
            } finally {
                setSaving(false);
            }
        });
        return running.current;
    }

    function change(next: Chosen) {
        setValues(next);
        waiting.current = next;
        window.clearTimeout(timer.current);
        timer.current = window.setTimeout(() => void flush(), 700);
    }

    async function publish() {
        setBusy(true);
        try {
            if (!(await flush())) return;
            setAbout(await post<Described>(`v1/admin/themes/${name}/publish`));
            message.success('Khách đã thấy giao diện này');
        } catch (e) {
            message.error(explained(e));
        } finally {
            setBusy(false);
        }
    }

    async function discard() {
        setBusy(true);
        window.clearTimeout(timer.current);
        waiting.current = null;
        try {
            await running.current;
            const found = await del<Described>(`v1/admin/themes/${name}/draft`);
            running.current = Promise.resolve(true);
            setAbout(found);
            setValues(keyed(found.values));
            setWrong('');
            refresh();
        } catch (e) {
            message.error(explained(e));
        } finally {
            setBusy(false);
        }
    }

    if (error) return <PageContainer title="Giao diện" onBack={() => navigate('/content/themes')}><Alert type="error" title={error} /></PageContainer>;
    if (!about || !values) return <Spin style={{ display: 'block', margin: '80px auto' }} />;

    const sectionsOf = (page: string): ReactNode => {
        const list = values.pages[page] ?? [];
        const set = (next: Section[]) => change({ ...values, pages: { ...values.pages, [page]: next } });
        return (
            <Flex vertical gap={8}>
                <Collapse size="small" items={list.map((s, i) => ({
                    key: s.key ?? i,
                    label: <span style={{ opacity: s.enabled ? 1 : 0.5 }}>{about.sections[s.type]?.label ?? s.type}</span>,
                    extra: (
                        // Its own clicks and keys, not the panel's.
                        <Space size={4} onClick={(e) => e.stopPropagation()} onKeyDown={(e) => e.stopPropagation()}>
                            <Switch size="small" checked={s.enabled} aria-label="Hiện phần này" onChange={(enabled) => set(list.map((o) => (o === s ? { ...o, enabled } : o)))} />
                            <OrderButtons index={i} count={list.length} onMove={(by) => set(moved(list, i, by))} onRemove={() => set(list.filter((o) => o !== s))} />
                        </Space>
                    ),
                    children: <Fields fields={about.sections[s.type]?.settings ?? []} values={s.settings} categories={categories}
                        onChange={(settings) => set(list.map((o) => (o === s ? { ...o, settings } : o)))} />,
                }))} />
                <Dropdown trigger={['click']} disabled={list.length >= 40} menu={{
                    items: Object.entries(about.sections).map(([key, s]) => ({ key, label: s.label })),
                    onClick: ({ key }) => set([...list, {
                        key: nextKey++, type: key, enabled: true,
                        settings: Object.fromEntries((about.sections[key].settings ?? []).filter((f) => f.default !== undefined).map((f) => [f.id, f.default])),
                    }]),
                }}>
                    <Button icon={<PlusOutlined />}>Thêm phần</Button>
                </Dropdown>
            </Flex>
        );
    };

    return (
        <PageContainer
            title={about.theme.title}
            onBack={() => navigate('/content/themes')}
            tags={[
                ...(about.active ? [<Tag key="on" color="green">Đang dùng</Tag>] : []),
                ...(about.has_draft ? [<Tag key="draft" color="gold">Có thay đổi chưa đăng</Tag>] : []),
                ...(saving ? [<Tag key="saving">Đang lưu nháp…</Tag>] : []),
            ]}
            extra={[
                <Popconfirm key="undo" title="Bỏ mọi thay đổi chưa đăng?" okText="Bỏ thay đổi" cancelText="Giữ lại" onConfirm={discard} disabled={!about.has_draft && !wrong}>
                    <Button disabled={busy || (!about.has_draft && !wrong)}>Bỏ thay đổi</Button>
                </Popconfirm>,
                <Popconfirm key="go" title={about.active ? 'Đăng các thay đổi cho khách thấy?' : 'Đổi cửa hàng sang giao diện này?'} okText="Đăng" cancelText="Chưa" onConfirm={publish}>
                    <Button type="primary" loading={busy} disabled={!!wrong || (about.active && !about.has_draft && !waiting.current)}>{about.active ? 'Đăng' : 'Dùng giao diện này'}</Button>
                </Popconfirm>,
            ]}
        >
            {wrong && <Alert type="error" showIcon title="Chưa lưu được" description={wrong} style={{ marginBottom: 16 }} />}
            <Flex gap={16} wrap align="flex-start">
                <div style={{ flex: '1 1 320px', maxWidth: 440, minWidth: 0 }}>
                    <Collapse defaultActiveKey={['page-home']} items={[
                        ...Object.entries(about.theme.pages).map(([page, p]) => ({ key: `page-${page}`, label: p.label, children: sectionsOf(page) })),
                        ...about.theme.settings.map((g) => ({
                            key: `group-${g.label}`, label: g.label,
                            children: <Fields fields={g.fields} values={values.settings} categories={categories} onChange={(settings) => change({ ...values, settings })} />,
                        })),
                    ]} />
                </div>
                <Card size="small" title="Xem thử" style={{ flex: '3 1 420px', minWidth: 0, position: 'sticky', top: 72 }} styles={{ body: { padding: 0, background: '#f0f0f0' } }}
                    extra={<Segmented size="small" value={width} onChange={setWidth} options={[{ value: 'full', label: 'Máy tính' }, { value: 'phone', label: 'Điện thoại' }]} />}>
                    <iframe ref={frame} title="Xem thử cửa hàng" src={`/admin/preview/${name}`}
                        style={{ display: 'block', margin: '0 auto', width: width === 'phone' ? 390 : '100%', maxWidth: '100%', height: 'calc(100vh - 230px)', minHeight: 480, border: 0, background: '#fff' }} />
                </Card>
            </Flex>
        </PageContainer>
    );
}
