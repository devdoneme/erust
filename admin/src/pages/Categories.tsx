import { useEffect, useState } from 'react';
import { PageContainer, ProCard, ProForm, ProFormSelect, ProFormSwitch, ProFormText } from '@ant-design/pro-components';
import { DeleteOutlined, PlusOutlined } from '@ant-design/icons';
import { Alert, App, Button, Checkbox, Empty, Input, Select, Space, Table, Tabs, Tree, Typography } from 'antd';
import { get, message as text, post, put } from '../api';
import { categoryOptions, loadCategories, type Category } from '../categories';
import type { Attribute, Schema } from '../schema';

interface Detail { id: number; name: string; slug?: string; parent_id: number; is_active: boolean; attribute_schema: Schema }
/** An attribute as a table row; `rest` is what the table does not show. */
interface Row { key: number; code: string; title: string; kind: string; choices: string[]; required: boolean; variant: boolean; rest: Attribute }

const KINDS = [
    { value: 'string', label: 'Chữ' }, { value: 'choice', label: 'Chọn một' }, { value: 'integer', label: 'Số nguyên' },
    { value: 'number', label: 'Số thập phân' }, { value: 'boolean', label: 'Có / Không' }, { value: 'array', label: 'Nhiều giá trị' },
    { value: 'object', label: 'Khác (JSON)' },
];
let next = 1;

function toRows(schema: Schema): Row[] {
    return Object.entries(schema.properties ?? {}).map(([code, a]) => ({
        key: next++, code, title: a.title ?? '', required: schema.required?.includes(code) ?? false, variant: !!a['x-variant'], rest: a,
        kind: a.enum ? 'choice' : a.type ?? 'string', choices: (a.enum ?? a.items?.enum ?? []).map(String),
    }));
}

/** Back into the schema it came from, so other keywords in it survive. */
function toSchema(rows: Row[], base: Schema): Schema {
    const properties: Record<string, Attribute> = {};
    for (const r of rows) {
        const { title: _t, enum: before, 'x-variant': _v, ...rest } = r.rest;
        const a: Attribute = { ...rest };
        if (r.title.trim()) a.title = r.title.trim();
        if (r.variant) a['x-variant'] = true;
        if (r.kind === 'choice') {
            const numbers = !!before?.length && before.every((v) => typeof v === 'number') && r.choices.every((c) => c !== '' && !Number.isNaN(Number(c)));
            a.enum = numbers ? r.choices.map(Number) : r.choices;
            if (!numbers && a.type) a.type = 'string';
        } else {
            a.type = r.kind;
            if (r.kind === 'array') a.items = r.choices.length ? { ...a.items, enum: r.choices } : { type: a.items?.type ?? 'string' };
        }
        properties[r.code.trim()] = a;
    }
    return { ...base, type: 'object', properties, required: rows.filter((r) => r.required).map((r) => r.code.trim()) };
}

function wrong(rows: Row[]): string {
    const codes = rows.map((r) => r.code.trim());
    if (codes.some((c) => !/^[A-Za-z0-9_]{1,60}$/.test(c))) return 'Mã thuộc tính chỉ gồm chữ không dấu, số và dấu gạch dưới.';
    if (new Set(codes).size !== codes.length) return 'Có hai thuộc tính trùng mã.';
    if (rows.some((r) => r.kind === 'choice' && r.choices.length === 0)) return 'Thuộc tính kiểu “Chọn một” cần có danh sách giá trị.';
    return '';
}

function Editor({ category, saved }: { category?: Detail; saved: (id: number) => void }) {
    const { message } = App.useApp();
    const [rows, setRows] = useState<Row[]>(() => toRows(category?.attribute_schema ?? {}));
    const [base, setBase] = useState<Schema>(category?.attribute_schema ?? {});
    const [json, setJson] = useState('');
    const [tab, setTab] = useState('table');
    const change = (key: number, part: Partial<Row>) => setRows(rows.map((r) => (r.key === key ? { ...r, ...part } : r)));

    function fromJson(): Schema | null {
        try {
            const found = JSON.parse(json) as Schema;
            if (typeof found !== 'object' || found === null || Array.isArray(found)) throw new Error('phải là một đối tượng');
            return found;
        } catch (e) {
            message.error(`JSON chưa đúng: ${text(e)}`);
            return null;
        }
    }
    function open(to: string) {
        if (to === 'json') {
            setJson(JSON.stringify(toSchema(rows, base), null, 2));
        } else {
            const found = fromJson();
            if (!found) return;
            setBase(found);
            setRows(toRows(found));
        }
        setTab(to);
    }

    async function save(values: { name: string; slug?: string; parent_id?: number; is_active: boolean }) {
        if (tab === 'table') {
            const problem = wrong(rows);
            if (problem) return void message.warning(problem);
        }
        const attribute_schema = tab === 'json' ? fromJson() : toSchema(rows, base);
        if (!attribute_schema) return;
        try {
            const body = { ...values, slug: values.slug || undefined, attribute_schema };
            const found = category ? await put<Detail>(`v1/categories/${category.id}`, body) : await post<Detail>('v1/categories', body);
            message.success('Đã lưu danh mục');
            saved(found.id);
        } catch (e) {
            message.error({ content: text(e), duration: 8 });
        }
    }

    return (
        <ProForm initialValues={category ?? { parent_id: 2, is_active: true }} onFinish={save}
            submitter={{ searchConfig: { submitText: 'Lưu danh mục' }, resetButtonProps: false }}>
            <ProForm.Group>
                <ProFormText name="name" label="Tên" width="md" rules={[{ required: true, message: 'Cần nhập tên' }]} />
                <ProFormText name="slug" label="Đường dẫn" width="md" placeholder="Tự tạo từ tên" />
                {!category && <ProFormSelect name="parent_id" label="Thuộc danh mục" width="md" request={categoryOptions} showSearch allowClear={false} />}
                <ProFormSwitch name="is_active" label="Hiển thị" />
            </ProForm.Group>
            <Typography.Title level={5}>Thuộc tính sản phẩm</Typography.Title>
            <Tabs activeKey={tab} onChange={open} items={[
                {
                    key: 'table', label: 'Bảng', children: (
                        <>
                            <Table<Row> size="small" rowKey="key" dataSource={rows} pagination={false} scroll={{ x: 'max-content' }}
                                locale={{ emptyText: 'Chưa có thuộc tính' }} columns={[
                                    { title: 'Mã', width: 130, render: (_, r) => <Input value={r.code} aria-label="Mã" placeholder="size" onChange={(e) => change(r.key, { code: e.target.value })} /> },
                                    { title: 'Tên hiển thị', width: 150, render: (_, r) => <Input value={r.title} aria-label="Tên hiển thị" placeholder="Kích cỡ" onChange={(e) => change(r.key, { title: e.target.value })} /> },
                                    { title: 'Kiểu', width: 140, render: (_, r) => <Select value={r.kind} aria-label="Kiểu" options={KINDS} style={{ width: 130 }} onChange={(kind) => change(r.key, { kind })} /> },
                                    {
                                        title: 'Danh sách giá trị', width: 240, render: (_, r) => (['choice', 'array'].includes(r.kind)
                                            ? <Select mode="tags" open={false} suffixIcon={null} value={r.choices} aria-label="Danh sách giá trị" style={{ width: 230 }} placeholder="Gõ rồi Enter" tokenSeparators={[',']} onChange={(choices) => change(r.key, { choices })} />
                                            : '—'),
                                    },
                                    { title: 'Bắt buộc', align: 'center', render: (_, r) => <Checkbox checked={r.required} aria-label="Bắt buộc" onChange={(e) => change(r.key, { required: e.target.checked })} /> },
                                    { title: 'Biến thể', align: 'center', render: (_, r) => <Checkbox checked={r.variant} aria-label="Biến thể" onChange={(e) => change(r.key, { variant: e.target.checked })} /> },
                                    { render: (_, r) => <Button type="text" danger icon={<DeleteOutlined />} aria-label="Xóa thuộc tính" onClick={() => setRows(rows.filter((o) => o.key !== r.key))} /> },
                                ]} />
                            <Button type="dashed" block icon={<PlusOutlined />} style={{ margin: '12px 0 24px' }}
                                onClick={() => setRows([...rows, { key: next++, code: '', title: '', kind: 'string', choices: [], required: false, variant: false, rest: {} }])}>
                                Thêm thuộc tính
                            </Button>
                        </>
                    ),
                },
                { key: 'json', label: 'JSON Schema', children: <Input.TextArea value={json} onChange={(e) => setJson(e.target.value)} autoSize={{ minRows: 10, maxRows: 30 }} style={{ fontFamily: 'monospace', marginBottom: 24 }} /> },
            ]} />
        </ProForm>
    );
}

interface Node { key: number; title: string; children: Node[] }

function tree(all: Category[], parent: number | null): Node[] {
    return all.filter((c) => c.parent_id === parent).map((c) => ({
        key: c.id, title: `${c.name} (${c.products})${c.is_active ? '' : ' — ẩn'}`, children: tree(all, c.id),
    }));
}

export default function Categories() {
    const [all, setAll] = useState<Category[]>([]);
    const [picked, setPicked] = useState<Detail | 'new'>();
    // Makes the form anew after saving.
    const [version, setVersion] = useState(0);
    const [error, setError] = useState('');
    const reload = () => loadCategories().then(setAll, (e) => setError(text(e)));
    useEffect(() => { void reload(); }, []);
    async function pick(id: number) {
        try {
            setPicked(await get<Detail>(`v1/categories/${id}`));
            setVersion((v) => v + 1);
        } catch (e) {
            setError(text(e));
        }
    }
    // The root holds the shops' trees and is not a category itself.
    const roots = tree(all, null).flatMap((root) => root.children);
    return (
        <PageContainer title="Danh mục" extra={<Button type="primary" icon={<PlusOutlined />} onClick={() => { setPicked('new'); setVersion(version + 1); }}>Thêm danh mục</Button>}>
            {error && <Alert type="error" title={error} style={{ marginBottom: 16 }} />}
            <ProCard ghost gutter={[16, 16]} wrap>
                <ProCard colSpan={{ xs: 24, lg: 7 }}>
                    {all.length > 0 && <Tree blockNode defaultExpandAll treeData={roots} selectedKeys={picked && picked !== 'new' ? [picked.id] : []}
                        onSelect={(keys) => keys[0] !== undefined && pick(Number(keys[0]))} />}
                </ProCard>
                <ProCard colSpan={{ xs: 24, lg: 17 }}>
                    {picked ? (
                        <Editor key={version} category={picked === 'new' ? undefined : picked} saved={(id) => { void reload(); void pick(id); }} />
                    ) : <Empty description={<Space>Chọn một danh mục để sửa</Space>} />}
                </ProCard>
            </ProCard>
        </PageContainer>
    );
}
