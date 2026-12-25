import { useEffect, useState } from 'react';
import {
    FooterToolbar, PageContainer, ProCard, ProForm, ProFormDigit, ProFormSelect, ProFormSwitch, ProFormText,
} from '@ant-design/pro-components';
import { DeleteOutlined, PlusOutlined } from '@ant-design/icons';
import { Alert, App, Button, Checkbox, Form, Input, Select, Space, Spin, Table, Tooltip, Typography } from 'antd';
import { Link, useNavigate, useParams } from 'react-router-dom';
import { get, message as text, post, PRODUCT_STATUS, put, current as session } from '../api';
import { categoryOptions } from '../categories';
import Pictures from './Pictures';
import { filled, label, SchemaField, type Schema } from '../schema';

interface Variant {
    id?: number; sku: string; barcode?: string | null; base_price?: number; cost_price?: number; weight_gram?: number;
    is_active: boolean; variant_options: Record<string, unknown>; qty?: number;
}
interface Detail { id: number; category_id: number | null; name: string; slug?: string; status: string; specs: Record<string, unknown>; variants: Variant[] }
interface Values extends Omit<Detail, 'id'> { axes: string[] }

const plain = (value: unknown) => String(value).normalize('NFD').replace(/[\u0300-\u036f]/g, '').replace(/đ/gi, 'd')
    .replace(/[^a-z0-9]+/gi, '').toUpperCase();
const same = (a: Record<string, unknown>, b: Record<string, unknown>, axes: string[]) => axes.every((x) => a?.[x] === b?.[x]);

/** Rows for every combination of the chosen values that is not there yet. */
function Combine({ schema, axes, rows, add }: {
    schema: Schema; axes: string[]; rows: Variant[]; add: (rows: Variant[]) => void;
}) {
    const [values, setValues] = useState<Record<string, (string | number)[]>>({});
    const [prefix, setPrefix] = useState('');
    const ready = prefix.trim() !== '' && axes.every((a) => values[a]?.length);
    function make() {
        let all: Record<string, unknown>[] = [{}];
        for (const axis of axes) {
            const number = ['integer', 'number'].includes(schema.properties?.[axis]?.type ?? '');
            all = all.flatMap((found) => values[axis].map((v) => ({ ...found, [axis]: number ? Number(v) : v })));
        }
        const missing = all.filter((options) => !rows.some((r) => same(r.variant_options, options, axes)));
        add(missing.map((options) => ({
            sku: [prefix.trim(), ...axes.map((a) => plain(options[a]))].join('-'), is_active: true, variant_options: options, qty: 0,
            base_price: rows[0]?.base_price, cost_price: rows[0]?.cost_price, weight_gram: rows[0]?.weight_gram,
        })));
    }
    return (
        <Space wrap align="end" style={{ marginBottom: 16 }}>
            <div>
                <div>Đầu mã SKU</div>
                <Input style={{ width: 140 }} value={prefix} aria-label="Đầu mã SKU" placeholder="VD: AO" onChange={(e) => setPrefix(e.target.value)} />
            </div>
            {axes.map((axis) => (
                <div key={axis}>
                    <div>{label(axis, schema.properties?.[axis])}</div>
                    <Select mode={schema.properties?.[axis]?.enum ? 'multiple' : 'tags'} style={{ minWidth: 180 }} value={values[axis] ?? []}
                        aria-label={label(axis, schema.properties?.[axis])} placeholder="Chọn các giá trị"
                        options={schema.properties?.[axis]?.enum?.map((value) => ({ value, label: String(value) }))}
                        onChange={(v) => setValues({ ...values, [axis]: v })} />
                </div>
            ))}
            <Button disabled={!ready} onClick={make}>Tạo tổ hợp</Button>
        </Space>
    );
}

export default function Product() {
    const { id } = useParams();
    const creating = id === 'new';
    const navigate = useNavigate();
    const { message } = App.useApp();
    const [form] = ProForm.useForm<Values>();
    const [loaded, setLoaded] = useState<Detail>();
    const [error, setError] = useState('');
    const [schema, setSchema] = useState<Schema>({});
    const [several, setSeveral] = useState(false);
    const category = Form.useWatch('category_id', form);
    const axes: string[] = Form.useWatch('axes', form) ?? [];
    const properties = schema.properties ?? {};
    const required = schema.required ?? [];

    function fill(p: Detail) {
        const hasOptions = p.variants.some((v) => Object.keys(v.variant_options).length > 0) || p.variants.length !== 1;
        setLoaded(p);
        setSeveral(hasOptions);
        form.setFieldsValue({
            ...p, category_id: p.category_id ?? undefined as never,
            axes: [...new Set(p.variants.flatMap((v) => Object.keys(v.variant_options)))],
        });
    }
    useEffect(() => {
        if (!creating) get<Detail>(`v1/products/${id}`).then(fill, (e) => setError(text(e)));
    }, [id]);
    useEffect(() => {
        if (!category) return;
        let stale = false;
        get<{ attribute_schema: Schema }>(`v1/categories/${category}`).then((c) => {
            if (stale) return;
            setSchema(c.attribute_schema);
            // A new product starts with what the category marks as variants.
            if (creating) {
                form.setFieldValue('axes', Object.entries(c.attribute_schema.properties ?? {}).filter(([, a]) => a['x-variant']).map(([n]) => n));
            }
        }, (e) => message.error(text(e)));
        return () => { stale = true; };
    }, [category]);

    async function save(values: Values) {
        const chosen = several ? values.axes ?? [] : [];
        if (several && !values.variants?.length) {
            message.warning('Cần ít nhất một biến thể.');
            return;
        }
        // Attributes without a field (not in the schema, or objects) are kept.
        const hidden = Object.fromEntries(Object.entries(loaded?.specs ?? {}).filter(([n]) => !properties[n] || properties[n].type === 'object'));
        const specs = { ...hidden, ...filled(values.specs) };
        for (const axis of chosen) delete specs[axis];
        const body = {
            category_id: values.category_id, name: values.name, slug: values.slug || undefined, status: values.status, specs,
            variants: values.variants.map((v) => {
                const before = loaded?.variants.find((o) => o.sku === v.sku);
                return {
                    sku: v.sku, barcode: v.barcode ?? '', base_price: v.base_price, cost_price: v.cost_price ?? 0, weight_gram: v.weight_gram ?? 0,
                    is_active: several ? v.is_active !== false : undefined,
                    variant_options: several ? filled(Object.fromEntries(chosen.map((a) => [a, v.variant_options?.[a]]))) : undefined,
                    // Sent only when changed: orders may have taken some meanwhile.
                    qty: v.qty === before?.qty ? undefined : v.qty ?? 0,
                };
            }),
        };
        try {
            const saved = creating ? await post<Detail>('v1/products', body) : await put<Detail>(`v1/products/${id}`, body);
            message.success('Đã lưu sản phẩm');
            if (creating) navigate(`/catalog/products/${saved.id}`, { replace: true });
            else fill(saved);
        } catch (e) {
            message.error({ content: text(e), duration: 8 });
        }
    }

    if (error) return <PageContainer title="Sản phẩm"><Alert type="error" title={error} /></PageContainer>;
    if (!creating && !loaded) return <Spin style={{ display: 'block', margin: '80px auto' }} />;
    const currency = session().base_currency;
    const specs = Object.entries(properties).filter(([name]) => !(several && axes.includes(name)));
    const priceRules = [{ required: true, message: 'Cần nhập giá' }];

    return (
        <PageContainer
            title={creating ? 'Thêm sản phẩm' : loaded?.name}
            breadcrumb={{ items: [{ title: <Link to="/catalog/products">Sản phẩm</Link> }, { title: creating ? 'Thêm mới' : loaded?.name }] }}
        >
            <ProForm<Values>
                form={form}
                initialValues={loaded ? undefined : { status: 'active', axes: [], variants: [{ is_active: true, variant_options: {} }] }}
                submitter={{ render: (_, buttons) => <FooterToolbar>{buttons[1]}</FooterToolbar>, searchConfig: { submitText: 'Lưu sản phẩm' } }}
                onFinish={save}
                scrollToFirstError
            >
                <ProCard title="Thông tin chung" style={{ marginBottom: 16 }}>
                    <ProFormText name="name" label="Tên sản phẩm" rules={[{ required: true, message: 'Cần nhập tên' }]} />
                    <ProForm.Group>
                        <ProFormSelect name="category_id" label="Danh mục" width="md" request={categoryOptions} showSearch
                            rules={[{ required: true, message: 'Cần chọn danh mục' }]} />
                        <ProFormSelect name="status" label="Trạng thái" width="sm" allowClear={false}
                            options={Object.entries(PRODUCT_STATUS).map(([value, s]) => ({ value, label: s.text }))} />
                        <ProFormText name="slug" label="Đường dẫn" width="md" placeholder="Tự tạo từ tên" />
                    </ProForm.Group>
                </ProCard>
                {category && (
                    <ProCard title="Thông số" subTitle="Theo danh mục đã chọn" style={{ marginBottom: 16 }}>
                        {specs.length === 0 ? <Typography.Text type="secondary">Danh mục này chưa khai báo thuộc tính.</Typography.Text> : (
                            <div style={{ display: 'grid', gridTemplateColumns: 'repeat(auto-fill, minmax(220px, 1fr))', columnGap: 16 }}>
                                {specs.map(([name, a]) => (
                                    <SchemaField key={name} name={['specs', name]} code={name} attribute={a} required={required.includes(name)} />
                                ))}
                            </div>
                        )}
                    </ProCard>
                )}
                {loaded ? <Pictures product={loaded.id} variants={loaded.variants} /> : (
                    <ProCard title="Hình ảnh" style={{ marginBottom: 16 }}><Typography.Text type="secondary">Lưu sản phẩm trước, sau đó thêm ảnh ở đây.</Typography.Text></ProCard>
                )}
                <ProCard title={several ? 'Biến thể' : 'Giá và tồn kho'}
                    extra={creating && <Checkbox checked={several} onChange={(e) => {
                        setSeveral(e.target.checked);
                        form.setFieldValue('variants', e.target.checked ? [] : [{ is_active: true, variant_options: {} }]);
                    }}>Có nhiều biến thể (size, màu…)</Checkbox>}
                >
                    <div hidden={!several}>
                        <ProFormSelect name="axes" label="Biến thể khác nhau ở" mode="multiple" width="lg"
                            disabled={!creating && !!loaded?.variants.length}
                            options={Object.entries(properties).map(([value, a]) => ({ value, label: label(value, a) }))} />
                    </div>
                    {several ? (
                        <Form.List name="variants">
                            {(fields, { add, remove }) => (
                                <>
                                    {axes.length > 0 && <Combine schema={schema} axes={axes} rows={form.getFieldValue('variants') ?? []} add={(rows) => rows.forEach((r) => add(r))} />}
                                    <Table size="small" rowKey="key" dataSource={fields} pagination={false} scroll={{ x: 'max-content' }} columns={[
                                        ...axes.map((axis) => ({
                                            title: label(axis, properties[axis]), key: axis, width: 130,
                                            render: (_: unknown, f: { name: number }) => (
                                                <SchemaField bare name={[f.name, 'variant_options', axis]} code={axis} attribute={properties[axis] ?? {}} required />
                                            ),
                                        })),
                                        {
                                            title: 'SKU', width: 180, render: (_, f) => (
                                                <Form.Item name={[f.name, 'sku']} noStyle rules={[{ required: true, message: 'Cần SKU' }]}>
                                                    <SkuInput locked={!!form.getFieldValue(['variants', f.name, 'id'])} />
                                                </Form.Item>
                                            ),
                                        },
                                        { title: `Giá bán (${currency})`, width: 130, render: (_, f) => <ProFormDigit name={[f.name, 'base_price']} min={0} rules={priceRules} formItemProps={{ style: { marginBottom: 0 } }} /> },
                                        { title: 'Giá vốn', width: 120, render: (_, f) => <ProFormDigit name={[f.name, 'cost_price']} min={0} formItemProps={{ style: { marginBottom: 0 } }} /> },
                                        { title: 'Bán online', width: 100, render: (_, f) => <ProFormDigit name={[f.name, 'qty']} min={0} fieldProps={{ precision: 0 }} formItemProps={{ style: { marginBottom: 0 } }} /> },
                                        { title: 'Mã vạch', width: 150, render: (_, f) => <ProFormText name={[f.name, 'barcode']} formItemProps={{ style: { marginBottom: 0 } }} /> },
                                        { title: 'Nặng (g)', width: 100, render: (_, f) => <ProFormDigit name={[f.name, 'weight_gram']} min={0} fieldProps={{ precision: 0 }} formItemProps={{ style: { marginBottom: 0 } }} /> },
                                        { title: 'Bán', width: 70, render: (_, f) => <ProFormSwitch name={[f.name, 'is_active']} formItemProps={{ style: { marginBottom: 0 } }} /> },
                                        {
                                            width: 50, render: (_, f) => (form.getFieldValue(['variants', f.name, 'id']) ? null : (
                                                <Button type="text" danger icon={<DeleteOutlined />} aria-label="Bỏ dòng" onClick={() => remove(f.name)} />
                                            )),
                                        },
                                    ]} />
                                    <Button type="dashed" block icon={<PlusOutlined />} style={{ marginTop: 12 }} disabled={axes.length === 0}
                                        onClick={() => add({ is_active: true, variant_options: {}, qty: 0 })}>Thêm biến thể</Button>
                                </>
                            )}
                        </Form.List>
                    ) : (
                        <ProForm.Group>
                            <ProFormText name={['variants', 0, 'sku']} label="SKU" width="sm" disabled={!creating} rules={[{ required: true, message: 'Cần nhập SKU' }]} />
                            <ProFormDigit name={['variants', 0, 'base_price']} label={`Giá bán (${currency})`} width="sm" min={0} rules={priceRules} />
                            <ProFormDigit name={['variants', 0, 'cost_price']} label="Giá vốn" width="sm" min={0} />
                            <ProFormDigit name={['variants', 0, 'qty']} label="Bán online được" width="xs" min={0} fieldProps={{ precision: 0 }} />
                            <ProFormText name={['variants', 0, 'barcode']} label="Mã vạch" width="sm" />
                            <ProFormDigit name={['variants', 0, 'weight_gram']} label="Khối lượng (g)" width="xs" min={0} fieldProps={{ precision: 0 }} />
                        </ProForm.Group>
                    )}
                </ProCard>
            </ProForm>
        </PageContainer>
    );
}

/** A saved SKU is what orders and marketplaces know the variant by. */
function SkuInput({ locked, value, onChange, id }: { locked: boolean; value?: string; onChange?: (v: string) => void; id?: string }) {
    const input = <Input id={id} value={value} disabled={locked} maxLength={64} onChange={(e) => onChange?.(e.target.value)} />;
    return locked ? <Tooltip title="Mã đã lưu không đổi được">{input}</Tooltip> : input;
}
