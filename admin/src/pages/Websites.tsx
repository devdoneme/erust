import { type ReactNode, useEffect, useState } from 'react';
import { ModalForm, PageContainer, ProFormDigit, ProFormSelect, ProFormSwitch, ProFormText, ProTable } from '@ant-design/pro-components';
import { App, Button, Popconfirm, Space, Tag, Typography } from 'antd';
import { Link } from 'react-router-dom';
import { ACL, del, get, may, message as text, post, put } from '../api';
import { categoryOptions } from '../categories';
import { inVietnamese } from '../operations';

interface Website { id: number; code: string; name: string; default_group_id: number; sort_order: number; is_default: boolean }
interface Group { id: number; website_id: number; code: string; name: string; root_category_id: number; default_store_id: number }
interface View { id: number; code: string; name: string; website_id: number; store_group_id: number; is_active: number; sort_order: number }
interface Config { id: number; locale: string; default_display_currency_code: string; base_url: string | null }
interface Row { key: string; level: string; name: string; code: string; notes: ReactNode; actions: ReactNode; children?: Row[] }
interface All { sites: Website[]; groups: Group[]; views: View[]; configs: Config[] }
type Values = Record<string, unknown>;

const code = <ProFormText name="code" label="Mã" extra="Không đổi được về sau." rules={[{ required: true, pattern: /^[a-z][a-z0-9_]{0,31}$/, message: 'Bắt đầu bằng chữ thường, chỉ dùng chữ thường, số và _' }]} />;
const name = <ProFormText name="name" label="Tên" rules={[{ required: true, whitespace: true }]} />;
const order = <ProFormDigit name="sort_order" label="Thứ tự" min={0} fieldProps={{ precision: 0 }} />;

export default function Websites() {
    const { message } = App.useApp();
    const [all, setAll] = useState<All>();
    const [roots, setRoots] = useState<{ value: number; label: string }[]>([]);
    const reload = async () => {
        try {
            const [sites, groups, views, configs] = await Promise.all([
                get<Website[]>('rest/store/websites'), get<Group[]>('rest/store/storeGroups'), get<View[]>('rest/store/storeViews'), get<Config[]>('rest/store/storeConfigs'),
            ]);
            // Number 0 is the admin's own.
            setAll({ sites: sites.filter((s) => s.id > 0), groups: groups.filter((g) => g.id > 0), views: views.filter((v) => v.id > 0), configs });
        } catch (e) {
            message.error(text(e));
        }
    };
    useEffect(() => {
        void reload();
        // Needs a right of its own; the numbers do without it.
        categoryOptions().then(setRoots, () => undefined);
    }, []);

    const run = async (act: Promise<unknown>) => {
        try {
            await act;
            await reload();
            return true;
        } catch (e) {
            message.error({ content: inVietnamese(text(e)), duration: 6 });
            return false;
        }
    };
    const form = (title: string, trigger: string, initial: Values, fields: ReactNode, save: (v: Values) => Promise<unknown>, button = false) => (
        <ModalForm<Values> key={title} title={title} width={460} modalProps={{ destroyOnHidden: true }} initialValues={initial}
            trigger={button ? <Button type="primary">{trigger}</Button> : <a>{trigger}</a>} onFinish={(v) => run(save(v))}>{fields}</ModalForm>
    );
    const remove = (path: string, title: string, more?: string) => (
        <Popconfirm key="del" title={title} description={more} onConfirm={() => run(del(`rest/store/${path}`))}><a>Xóa</a></Popconfirm>
    );
    const rootName = (id: number) => (id === 1 ? 'Toàn bộ danh mục' : roots.find((r) => r.value === id)?.label ?? `#${id}`);
    const root = (now = 1) => (
        <ProFormSelect name="root_category_id" label="Danh mục gốc" allowClear={false} showSearch extra="Cửa hàng chỉ hiện các danh mục nằm dưới danh mục này."
            options={[...new Set([1, now, ...roots.map((r) => r.value)])].map((value) => ({ value, label: rootName(value) }))} />
    );

    const viewRow = (v: View, g: Group): Row => {
        const config = all!.configs.find((c) => c.id === v.id);
        const main = g.default_store_id === v.id;
        return {
            key: `v${v.id}`, level: 'Giao diện cửa hàng', name: v.name, code: v.code,
            notes: (
                <Space wrap size={4}>
                    {main && <Tag color="blue">Mặc định</Tag>}
                    {v.is_active === 1 ? null : <Tag color="red">Đang tắt</Tag>}
                    {config && <Typography.Text type="secondary">{[config.locale, config.default_display_currency_code, config.base_url].filter(Boolean).join(' · ')}</Typography.Text>}
                </Space>
            ),
            actions: (
                <Space>
                    {form(`Sửa ${v.name}`, 'Sửa', { name: v.name, sort_order: v.sort_order, is_active: v.is_active === 1 },
                        <>{name}{order}<ProFormSwitch name="is_active" label="Đang mở" disabled={main} extra={main && 'Giao diện mặc định của nhóm luôn mở.'} /></>,
                        (values) => put(`rest/store/storeViews/${v.id}`, { store: { name: values.name, sort_order: values.sort_order ?? 0, is_active: values.is_active } }))}
                    {may(ACL.config) && <Link to={`/stores/settings?scope=stores:${v.id}`}>Ngôn ngữ, địa chỉ, tiền tệ</Link>}
                    {remove(`storeViews/${v.id}`, `Xóa ${v.name}?`, 'Nội dung và cấu hình riêng của nó cũng bị xóa.')}
                </Space>
            ),
        };
    };
    const groupRow = (g: Group, w: Website): Row => {
        const views = all!.views.filter((v) => v.store_group_id === g.id);
        return {
            key: `g${g.id}`, level: 'Nhóm cửa hàng', name: g.name, code: g.code, children: views.map((v) => viewRow(v, g)),
            notes: <Space wrap size={4}>{w.default_group_id === g.id && <Tag color="blue">Mặc định</Tag>}<Typography.Text type="secondary">{rootName(g.root_category_id)}</Typography.Text></Space>,
            actions: (
                <Space>
                    {form(`Thêm giao diện vào ${g.name}`, 'Thêm giao diện', { sort_order: 0 }, <>{name}{code}{order}</>,
                        (v) => post('rest/store/storeViews', { store: { ...v, group_id: g.id } }))}
                    {form(`Sửa ${g.name}`, 'Sửa', { ...g, default_store_id: g.default_store_id || undefined },
                        <>{name}{root(g.root_category_id)}<ProFormSelect name="default_store_id" label="Giao diện mặc định" allowClear={false} options={views.filter((v) => v.is_active === 1).map((v) => ({ value: v.id, label: v.name }))} /></>,
                        (v) => put(`rest/store/storeGroups/${g.id}`, { group: { name: v.name, root_category_id: v.root_category_id, default_store_id: v.default_store_id } }))}
                    {views.length === 0 && remove(`storeGroups/${g.id}`, `Xóa ${g.name}?`)}
                </Space>
            ),
        };
    };
    const siteRow = (w: Website): Row => {
        const groups = all!.groups.filter((g) => g.website_id === w.id);
        return {
            key: `w${w.id}`, level: 'Website', name: w.name, code: w.code, children: groups.map((g) => groupRow(g, w)),
            notes: <Space size={4}>{w.is_default && <Tag color="blue">Mặc định</Tag>}{groups.every((g) => !g.default_store_id) && <Tag color="orange">Chưa có giao diện nào</Tag>}</Space>,
            actions: (
                <Space>
                    {form(`Thêm nhóm vào ${w.name}`, 'Thêm nhóm', { root_category_id: 1 }, <>{name}{code}{root()}</>,
                        (v) => post('rest/store/storeGroups', { group: { ...v, website_id: w.id } }))}
                    {form(`Sửa ${w.name}`, 'Sửa', { ...w, default_group_id: w.default_group_id || undefined },
                        <>
                            {name}{order}
                            <ProFormSelect name="default_group_id" label="Nhóm mặc định" allowClear={false} options={groups.map((g) => ({ value: g.id, label: g.name }))} />
                            <ProFormSwitch name="is_default" label="Website mặc định" disabled={w.is_default} extra="Mở khi địa chỉ khách vào không thuộc website nào." />
                        </>,
                        (v) => put(`rest/store/websites/${w.id}`, { website: {
                            name: v.name, sort_order: v.sort_order ?? 0, is_default: v.is_default === true && !w.is_default,
                            default_group_id: v.default_group_id === (w.default_group_id || undefined) ? undefined : v.default_group_id,
                        } }))}
                    {may(ACL.config) && <Link to={`/stores/settings?scope=websites:${w.id}`}>Cấu hình</Link>}
                    {groups.length === 0 && !w.is_default && remove(`websites/${w.id}`, `Xóa ${w.name}?`)}
                </Space>
            ),
        };
    };
    return (
        <PageContainer title="Website và cửa hàng" subTitle="Website có các nhóm, mỗi nhóm một danh mục gốc; mỗi giao diện trong nhóm thường là một ngôn ngữ">
            {/* Mounted once there is something to open: rows are only expanded at first. */}
            <ProTable<Row> key={all ? `${all.sites.length}-${all.groups.length}` : 'loading'} rowKey="key" search={false} options={false} pagination={false} loading={!all} dataSource={all?.sites.map(siteRow)} scroll={{ x: 'max-content' }}
                expandable={{ defaultExpandAllRows: true }}
                toolBarRender={() => [form('Thêm website', 'Thêm website', { sort_order: 0 }, <>{name}{code}{order}</>, (v) => post('rest/store/websites', { website: v }), true)]}
                columns={[
                    { title: 'Tên', render: (_, r) => <>{r.name} <Typography.Text type="secondary" style={{ fontSize: 12 }}>{r.level}</Typography.Text></> },
                    { title: 'Mã', render: (_, r) => <Typography.Text code>{r.code}</Typography.Text> },
                    { title: 'Thông tin', render: (_, r) => r.notes },
                    { title: '', render: (_, r) => r.actions },
                ]} />
        </PageContainer>
    );
}
