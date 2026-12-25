import { useEffect, useRef, useState } from 'react';
import {
    type ActionType, ModalForm, PageContainer, ProForm, ProFormDatePicker, ProFormDependency, ProFormDigit, ProFormSelect, ProFormSwitch,
    ProFormText, ProTable,
} from '@ant-design/pro-components';
import { PlusOutlined } from '@ant-design/icons';
import { App, Button, Popconfirm, Space, Tag } from 'antd';
import { ACL, current, del, get, may, message as text, money, post, put } from '../api';
import { categoryOptions } from '../categories';

type Kind = 'sales' | 'catalog';
interface Row { rule_id: number; name: string; is_active: boolean; from_date?: string; to_date?: string; simple_action: string; discount_amount: number; coupon_code?: string; times_used: number }
type Rule = Omit<Row, 'rule_id'> & {
    skus?: string[]; category_ids?: number[]; customer_group_ids?: number[]; website_ids?: number[]; sort_order?: number;
    discount_step?: number; discount_qty?: number; min_subtotal?: number; uses_per_coupon?: number; uses_per_customer?: number;
};

const ACTIONS: Record<Kind, Record<string, string>> = {
    sales: { by_percent: 'Giảm % giá sản phẩm', by_fixed: 'Giảm số tiền mỗi sản phẩm', cart_fixed: 'Giảm số tiền cả giỏ', buy_x_get_y: 'Mua X tặng Y' },
    catalog: { by_percent: 'Giảm %', by_fixed: 'Giảm số tiền', to_percent: 'Còn % giá gốc', to_fixed: 'Đồng giá' },
};
const path: Record<Kind, string> = { sales: 'rest/salesRules', catalog: 'rest/catalogRules' };

const amount = (r: Pick<Row, 'simple_action' | 'discount_amount'>) => (r.simple_action.endsWith('_percent') ? `${r.discount_amount}%`
    : r.simple_action === 'buy_x_get_y' ? `tặng ${r.discount_amount}` : money(r.discount_amount));

function RuleForm({ kind, id, close, saved }: { kind: Kind; id: number | 'new'; close: () => void; saved: () => void }) {
    const { message } = App.useApp();
    const cart = kind === 'sales';
    const [rule, setRule] = useState<Rule | undefined>(id === 'new' ? { is_active: true, simple_action: 'by_percent' } as Rule : undefined);
    useEffect(() => {
        if (id !== 'new') get<Rule>(`${path[kind]}/${id}`).then(setRule, (e) => { message.error(text(e)); close(); });
    }, []);
    if (!rule) return null;
    return (
        <ModalForm<Rule> open title={id === 'new' ? 'Thêm khuyến mãi' : rule.name} width={720} initialValues={rule} onOpenChange={(open) => !open && close()}
            onFinish={async (v) => {
                const buy = v.simple_action === 'buy_x_get_y';
                const body = {
                    ...v, from_date: v.from_date || null, to_date: v.to_date || null, sort_order: v.sort_order ?? 0,
                    skus: v.skus ?? [], category_ids: v.category_ids ?? [], customer_group_ids: v.customer_group_ids ?? [],
                    // No field here; kept as they are.
                    website_ids: rule.website_ids ?? [],
                    ...(cart && {
                        coupon_code: v.coupon_code?.trim() || null, discount_step: buy ? v.discount_step : 0, discount_qty: v.discount_qty ?? 0,
                        min_subtotal: v.min_subtotal ?? 0, uses_per_coupon: v.uses_per_coupon ?? 0, uses_per_customer: v.uses_per_customer ?? 0,
                    }),
                };
                try {
                    await (id === 'new' ? post(path[kind], { rule: body }) : put(`${path[kind]}/${id}`, { rule: body }));
                    message.success('Đã lưu khuyến mãi');
                    saved();
                    return true;
                } catch (e) {
                    message.error({ content: text(e), duration: 8 });
                    return false;
                }
            }}>
            <ProFormText name="name" label="Tên chương trình" rules={[{ required: true }]} />
            <ProForm.Group>
                <ProFormSelect name="simple_action" label="Cách giảm" width="md" valueEnum={ACTIONS[kind]} allowClear={false} rules={[{ required: true }]} />
                <ProFormDependency name={['simple_action']}>
                    {({ simple_action: action }: { simple_action?: string }) => (
                        <Space align="start">
                            {action === 'buy_x_get_y' && <ProFormDigit name="discount_step" label="Mua (X)" width="xs" min={1} fieldProps={{ precision: 0 }} rules={[{ required: true }]} />}
                            <ProFormDigit name="discount_amount" width="sm" min={0} max={action?.endsWith('_percent') ? 100 : undefined} rules={[{ required: true }]}
                                label={action === 'buy_x_get_y' ? 'Tặng (Y)' : action?.endsWith('_percent') ? 'Phần trăm' : `Số tiền (${current().base_currency})`} />
                        </Space>
                    )}
                </ProFormDependency>
                <ProFormSwitch name="is_active" label="Đang chạy" />
            </ProForm.Group>
            <ProForm.Group>
                <ProFormDatePicker name="from_date" label="Từ ngày" width="sm" />
                <ProFormDatePicker name="to_date" label="Đến hết ngày" width="sm" />
                {cart && <ProFormText name="coupon_code" label="Mã giảm giá" width="sm" tooltip="Để trống: tự áp dụng cho mọi giỏ hàng" />}
            </ProForm.Group>
            <ProForm.Group>
                <ProFormSelect name="skus" label="Chỉ các SKU" mode="tags" width="md" placeholder="Tất cả" fieldProps={{ tokenSeparators: [',', ' '] }} />
                {may(ACL.products, ACL.categories) && <ProFormSelect name="category_ids" label="Chỉ các danh mục" mode="multiple" width="md" placeholder="Tất cả" request={categoryOptions} />}
                {may(ACL.groups) && (
                    <ProFormSelect name="customer_group_ids" label="Chỉ các nhóm khách" mode="multiple" width="md" placeholder="Tất cả"
                        request={async () => (await get<{ items: { id: number; code: string }[] }>('rest/customerGroups/search')).items.map((g) => ({ value: g.id, label: g.code }))} />
                )}
            </ProForm.Group>
            {cart && (
                <ProForm.Group>
                    <ProFormDigit name="min_subtotal" label="Giỏ hàng từ" width="sm" min={0} />
                    <ProFormDigit name="discount_qty" label="Số sản phẩm giảm tối đa" width="xs" min={0} tooltip="0: không giới hạn" />
                    <ProFormDigit name="uses_per_coupon" label="Tổng lượt dùng mã" width="xs" min={0} tooltip="0: không giới hạn" />
                    <ProFormDigit name="uses_per_customer" label="Lượt mỗi khách" width="xs" min={0} tooltip="0: không giới hạn" />
                </ProForm.Group>
            )}
            <ProForm.Group>
                <ProFormDigit name="sort_order" label="Thứ tự ưu tiên" width="xs" min={0} fieldProps={{ precision: 0 }} />
                <ProFormSwitch name="stop_rules_processing" label="Không áp dụng tiếp chương trình sau" />
            </ProForm.Group>
        </ModalForm>
    );
}

function Rules({ kind }: { kind: Kind }) {
    const { message } = App.useApp();
    const table = useRef<ActionType>(null);
    const [editing, setEditing] = useState<number | 'new'>();
    return (
        <>
            {editing !== undefined && <RuleForm kind={kind} id={editing} close={() => setEditing(undefined)} saved={() => table.current?.reload()} />}
            <ProTable<Row> actionRef={table} rowKey="rule_id" search={false} scroll={{ x: 'max-content' }}
                toolBarRender={() => [<Button key="new" type="primary" icon={<PlusOutlined />} onClick={() => setEditing('new')}>Thêm khuyến mãi</Button>]}
                request={async () => ({ data: await get<Row[]>(`v1/admin/rules/${kind}`), success: true })}
                columns={[
                    { title: 'Tên', render: (_, r) => <a onClick={() => setEditing(r.rule_id)}>{r.name}</a> },
                    ...(kind === 'sales' ? [
                        { title: 'Mã', render: (_: unknown, r: Row) => (r.coupon_code ? <Tag>{r.coupon_code}</Tag> : 'Tự áp dụng') },
                        { title: 'Đã dùng', dataIndex: 'times_used', align: 'right' as const },
                    ] : []),
                    { title: 'Mức giảm', render: (_, r) => `${ACTIONS[kind][r.simple_action]}: ${amount(r)}` },
                    { title: 'Thời gian', render: (_, r) => (r.from_date || r.to_date ? `${r.from_date ?? '…'} → ${r.to_date ?? '…'}` : 'Không giới hạn') },
                    { title: 'Trạng thái', render: (_, r) => <Tag color={r.is_active ? 'green' : 'default'}>{r.is_active ? 'Bật' : 'Tắt'}</Tag> },
                    {
                        title: '', render: (_, r) => (
                            <Popconfirm title={`Xóa “${r.name}”?`} description="Không hoàn tác được." okText="Xóa" cancelText="Không" okButtonProps={{ danger: true }} onConfirm={async () => {
                                try {
                                    await del(`${path[kind]}/${r.rule_id}`);
                                    table.current?.reload();
                                } catch (e) {
                                    message.error(text(e));
                                }
                            }}><a>Xóa</a></Popconfirm>
                        ),
                    },
                ]} />
        </>
    );
}

export default function Promotions() {
    const tabs = [
        ...(may(ACL.cartRules) ? [{ key: 'sales', tab: 'Giỏ hàng và mã giảm giá' }] : []),
        ...(may(ACL.catalogRules) ? [{ key: 'catalog', tab: 'Giảm giá niêm yết' }] : []),
    ];
    const [tab, setTab] = useState(tabs[0].key);
    return (
        <PageContainer title="Khuyến mãi" tabList={tabs} tabActiveKey={tab} onTabChange={setTab}>
            <Rules key={tab} kind={tab as Kind} />
        </PageContainer>
    );
}
